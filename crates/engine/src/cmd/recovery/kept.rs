//! The recovery copies kept for saves whose folder has not been flushed. A save waits for the flush of
//! the folder it writes into for a bounded time only, and until that folder has been flushed a power
//! failure can bring back the file that the save replaced. The copy of a document that such a save leaves
//! without unsaved work stays until then, also when the document is closed or the app quits. Its details
//! name the saved files ([`Meta::saved_files`]). While these are on disk as they were saved, the copy has
//! nothing to recover, so it is not offered as one that a crash left. For a copy that an app which is gone
//! kept, each command looks at them again ([`is_kept`]).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use vectorcraft_format::Unflushed;

use super::{DOC_EXT, META_EXT, Meta, Owner, RecoveryStore, being_written, holding, remove_copy_files, turn_within};
use crate::Session;
use crate::cmd::fileio;
use crate::cmd::library::EditedItem;

/// How long saved files are looked at, for all the copies that a command lists, restores or discards.
#[cfg(not(test))]
pub(super) const LOOK_WAIT: Duration = Duration::from_secs(2);
/// A test waits for the answer, however busy the computer is.
#[cfg(test)]
pub(super) const LOOK_WAIT: Duration = Duration::MAX;

/// How long the details of a kept copy wait for another copy that is being written as the app quits.
pub(super) const QUIT_WAIT: Duration = Duration::from_secs(1);

/// A version of a file that a save wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileVersion {
    path: String,
    /// Its length in bytes.
    size: u64,
    /// The SHA-256 of its contents, in hexadecimal.
    sha256: String,
}

impl FileVersion {
    /// The version at `path` that has the contents `bytes`.
    pub(crate) fn holding(path: &str, bytes: &[u8]) -> Self {
        Self::new(path, bytes.len() as u64, <sha2::Sha256 as sha2::Digest>::digest(bytes).into())
    }

    /// The version at `path` that has the length `size` and contents with the SHA-256 `sha256`.
    pub(crate) fn new(path: &str, size: u64, sha256: [u8; 32]) -> Self {
        Self { path: fileio::absolute_path(path), size, sha256: sha256.iter().map(|byte| format!("{byte:02x}")).collect() }
    }

    /// Whether the file is still this version. `None` when that is not known, as where the file may not be
    /// read.
    #[cfg(not(target_arch = "wasm32"))]
    fn is_there(&self) -> Option<bool> {
        crate::file_access::check_read(&self.path).ok()?;
        let size = match std::fs::metadata(&self.path) {
            Ok(file) => file.is_file().then_some(file.len()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        if size != Some(self.size) {
            return Some(false);
        }
        fileio::file_sha256(&self.path).map(|sha256| Self::new(&self.path, self.size, sha256) == *self)
    }

    /// Starts a flush of the file's folder → the file, with what tells when that flush has worked. A folder
    /// that cannot be opened now is not known to be flushed. The next launch tries again.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_flush(self) -> UnflushedFile {
        let path = std::path::Path::new(&self.path);
        let (_, writes) = vectorcraft_format::noting_unflushed(|| vectorcraft_format::start_parent_flush(path));
        UnflushedFile { version: Some(self), writes }
    }
}

/// What `look` finds, when it answers within `wait`, which goes down by the time that the answer took. A
/// network folder may never answer. The look then goes on without anyone waiting for it.
#[cfg(not(target_arch = "wasm32"))]
fn within<T: Send + 'static>(wait: &mut Duration, look: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if wait.is_zero() {
        return None;
    }
    let (answer, answered) = std::sync::mpsc::channel();
    let asked = std::time::Instant::now();
    let work = move || {
        // Nobody listens any more when the look took too long.
        let _ = answer.send(look());
    };
    std::thread::Builder::new().name("vectorcraft-saved-files".into()).spawn(work).ok()?;
    let found = answered.recv_timeout(*wait).ok();
    *wait = wait.saturating_sub(asked.elapsed());
    found
}

/// A file that a save wrote into a folder that was not known to be flushed when the write returned.
#[derive(Clone, Debug)]
pub(crate) struct UnflushedFile {
    /// The version written; `None` when it is not known.
    pub(crate) version: Option<FileVersion>,
    /// What tells when its folder has been flushed.
    pub(crate) writes: Vec<Unflushed>,
}

impl UnflushedFile {
    /// Whether it is the file at `path`, to which the save wrote the document. Only the version of that one can
    /// be unknown: a save gives those of the files that it writes beside it.
    fn is_at(&self, path: &str) -> bool {
        self.version.as_ref().is_none_or(|version| version.path == path)
    }
}

/// The last save of a file whose folder was not known to be flushed when the save returned.
pub(super) struct UnflushedSave {
    /// The file the save wrote the document to.
    path: String,
    /// The item of the library in that file, for a document that is saved into a library.
    item: Option<EditedItem>,
    /// The document saved, while it was not saved anywhere else since.
    uid: Option<u64>,
    /// The files written that still need the flush of their folder.
    files: Vec<UnflushedFile>,
    /// The copy kept for this save.
    copy: Option<Kept>,
    /// An app that is gone kept the copy, and the last look found the saved files as they were saved
    /// ([`is_kept`]).
    adopted: bool,
}

impl UnflushedSave {
    fn flushed(&self) -> bool {
        self.files.iter().flat_map(|file| &file.writes).all(Unflushed::flushed)
    }

    /// The versions of [`Self::files`]; `None` when one is not known.
    fn versions(&self) -> Option<Vec<FileVersion>> {
        self.files.iter().map(|file| file.version.clone()).collect()
    }
}

/// A copy that no document needs any more.
struct Kept {
    store: Arc<dyn RecoveryStore>,
    /// Its name in the store.
    file: String,
    /// Its details name the saved files.
    noted: bool,
}

impl Kept {
    fn is(&self, store: &dyn RecoveryStore, file: &str) -> bool {
        self.file == file && self.store.location() == store.location()
    }

    /// Whether the store still has it. Yes when that cannot be told.
    fn is_there(&self) -> bool {
        let area = self.file.split_once('/').map_or("", |(area, _)| area);
        let entry = format!("{}{DOC_EXT}", self.file);
        self.store.list_area(area).map_or(true, |names| names.contains(&entry))
    }

    fn remove(&self, s: &Session) -> Result<(), String> {
        let store = self.store.as_ref();
        holding(s, store, &self.file, || remove_copy_files(store, &self.file))
    }

    /// Names the saved `files` in its details, unless they do already. Another copy that is being written
    /// gets `wait` to finish. What fails is tried again by the next [`settle_within`].
    fn note(&mut self, s: &Session, files: &[FileVersion], wait: Duration) {
        if self.noted {
            return;
        }
        let store = self.store.as_ref();
        let named = holding(s, store, &self.file, || {
            let _turn = turn_within(wait)?;
            let name = format!("{}{META_EXT}", self.file);
            let mut meta: Meta = serde_json::from_slice(&store.read(&name)?).map_err(|e| e.to_string())?;
            meta.saved_files = files.to_vec();
            store.write(&name, &serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?)
        });
        self.noted = named.is_ok();
    }
}

/// Document `uid` was saved to the file at `path`, for a library as its item `item`. `unflushed` are the
/// files of that save whose folder was not known to be flushed when they were written. When there are
/// none, the copies kept for earlier saves of that file go. The save of an item does not write the linked files
/// of the library's other items again, so the copies kept for those items go on waiting for them.
pub(crate) fn saved(s: &mut Session, uid: u64, path: &str, item: Option<&EditedItem>, unflushed: Vec<UnflushedFile>) {
    let path = fileio::absolute_path(path);
    let saves = &mut s.recovery.unflushed;
    for save in saves.iter_mut() {
        if save.uid == Some(uid) {
            save.uid = None;
        }
        if save.path != path {
            continue;
        }
        // The flush that this save still needs is enough for the earlier ones, whose version is gone.
        if save.item.as_ref() == item {
            save.files.clone_from(&unflushed);
            save.adopted = false;
        } else {
            // The file at `path` stays the first: the next launch finds the save by it.
            let others = std::mem::take(&mut save.files).into_iter().filter(|file| !file.is_at(&path));
            save.files = unflushed.iter().filter(|file| file.is_at(&path)).cloned().chain(others).collect();
        }
        if let Some(copy) = &mut save.copy {
            copy.noted = false;
        }
    }
    if !unflushed.is_empty() {
        match saves.iter_mut().find(|save| save.path == path && save.item.as_ref() == item) {
            Some(save) => save.uid = Some(uid),
            None => saves.push(UnflushedSave { path, item: item.cloned(), uid: Some(uid), files: unflushed, copy: None, adopted: false }),
        }
    }
    settle(s);
}

/// Document `uid` needs its copy `file` in `store` no more. The copy goes, unless the folder of the
/// document's last save is not known to be flushed. Then it is kept for that save, in place of an older one.
pub(super) fn retire(s: &mut Session, uid: u64, store: &Arc<dyn RecoveryStore>, file: &str) -> Result<(), String> {
    let copy = Kept { store: store.clone(), file: file.to_string(), noted: false };
    let Some(save) = s.recovery.unflushed.iter_mut().find(|save| save.uid == Some(uid) && !save.flushed()) else {
        return copy.remove(s);
    };
    let before = save.copy.replace(copy).filter(|before| !before.is(store.as_ref(), file));
    if let Some(before) = before
        && let Err(e) = before.remove(s)
    {
        log::warn!("Could not clean up superseded recovery copy {}: {e}", before.file);
    }
    settle(s);
    Ok(())
}

/// Whether document `uid` has a last save whose folder is not known to be flushed.
pub(super) fn waits_for_flush(s: &Session, uid: u64) -> bool {
    s.recovery.unflushed.iter().any(|save| save.uid == Some(uid) && !save.flushed())
}

/// The copy `file` in `store` is an open document's again, and not one kept for a save.
pub(super) fn take_back(s: &mut Session, store: &dyn RecoveryStore, file: &str) {
    for save in &mut s.recovery.unflushed {
        if save.copy.as_ref().is_some_and(|copy| copy.is(store, file)) {
            save.copy = None;
        }
    }
}

/// The names of the copies kept in area `area` of `store`.
pub(super) fn kept_in(s: &Session, store: &dyn RecoveryStore, area: &str) -> Vec<String> {
    let copies = s.recovery.unflushed.iter().filter_map(|save| save.copy.as_ref());
    let here = copies.filter(|copy| copy.store.location() == store.location() && copy.file.split_once('/').is_some_and(|(a, _)| a == area));
    here.map(|copy| copy.file.clone()).collect()
}

/// The copies kept for saves whose folder has been flushed since go. The details of the others name the
/// saved files.
pub(super) fn settle(s: &mut Session) {
    settle_within(s, Duration::ZERO);
}

/// [`settle`], in which another copy that is being written gets `wait` to finish.
pub(super) fn settle_within(s: &mut Session, wait: Duration) {
    let mut saves = std::mem::take(&mut s.recovery.unflushed);
    saves.retain_mut(|save| {
        // A job that is not done can have put newer, unsaved work into the copy. The copy waits for its end.
        if save.copy.as_ref().is_some_and(|copy| being_written(s, copy.store.as_ref(), &copy.file)) {
            return true;
        }
        if save.flushed() {
            // One that cannot be removed now is tried again.
            return save.copy.as_ref().is_some_and(|copy| copy.remove(s).is_err() && copy.is_there());
        }
        if let (Some(files), Some(copy)) = (save.versions(), &mut save.copy) {
            copy.note(s, &files, wait);
        }
        save.uid.is_some() || save.copy.is_some()
    });
    s.recovery.unflushed = saves;
}

/// Why [`on_disk`] gives no answer: the caller may not read a file, or the time was up.
struct NotKnown;

/// `files` with what tells when their folders have been flushed, if each of them is on disk as it was saved.
/// `Ok(None)` when one is not. They are looked at for `wait` at most ([`within`]).
#[cfg(not(target_arch = "wasm32"))]
fn on_disk(files: &[FileVersion], wait: &mut Duration) -> Result<Option<Vec<UnflushedFile>>, NotKnown> {
    let (files, scope) = (files.to_vec(), crate::file_access::ScopeHandle::capture());
    let look = move || {
        let mut known = true;
        for file in &files {
            match file.is_there() {
                Some(true) => {}
                Some(false) => return Ok(None),
                None => known = false,
            }
        }
        if known { Ok(Some(files.into_iter().map(FileVersion::start_flush).collect())) } else { Err(NotKnown) }
    };
    within(wait, move || scope.run(look)).unwrap_or(Err(NotKnown))
}

/// The browser has no files on disk.
#[cfg(target_arch = "wasm32")]
fn on_disk(_: &[FileVersion], _: &mut Duration) -> Result<Option<Vec<UnflushedFile>>, NotKnown> {
    Err(NotKnown)
}

/// Whether the copy `file` in `store`, which has the details `meta` and is in an area of `who`, has nothing
/// to recover: this session keeps it for a save of its own, or an app that is gone kept it and the saved files
/// are on disk as they were saved. The latter is looked at each time, for `wait` at most, which goes down by
/// the time that this took: a file can have changed since the last look, and another client may not read it.
/// This session goes on keeping such a copy until the folders of the files have been flushed, or until a look
/// finds a file that is not as it was saved. That copy does not go by itself any more.
pub(super) fn is_kept(s: &mut Session, store: &Arc<dyn RecoveryStore>, file: &str, meta: &Meta, who: Owner, wait: &mut Duration) -> bool {
    let keeps = |save: &UnflushedSave| save.copy.as_ref().is_some_and(|copy| copy.is(store.as_ref(), file));
    if s.recovery.unflushed.iter().any(|save| !save.adopted && keeps(save)) {
        return true;
    }
    let Some(first) = meta.saved_files.first().filter(|_| who == Owner::Gone) else { return false };
    let Ok(found) = on_disk(&meta.saved_files, wait) else { return false };
    s.recovery.unflushed.retain(|save| !keeps(save));
    let Some(files) = found else { return false };
    s.recovery.unflushed.push(UnflushedSave {
        path: first.path.clone(),
        item: None,
        uid: None,
        files,
        copy: Some(Kept { store: store.clone(), file: file.to_string(), noted: true }),
        adopted: true,
    });
    true
}

/// Only Unix flushes the folder of a file.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};
    use vectorcraft_format::HeldFolder;
    use vectorcraft_testkit::TempDir;

    use super::*;
    use crate::cmd::recovery::{self, FolderStore, forget_all, heartbeat};

    fn run(s: &mut Session, command: &str, params: Value) -> Value {
        s.execute(command, &params).unwrap_or_else(|e| panic!("{command} {params}: {e}"))
    }

    /// An app that keeps its copies in the folder `recovery`, with nothing open.
    fn app(recovery: &Path) -> Session {
        let mut s = Session::new();
        s.prefs.recovery_folder = recovery.to_str().unwrap().to_string();
        s
    }

    fn draw(s: &mut Session) {
        run(s, "shape.rectangle", json!({"x": 0, "y": 0, "width": 5, "height": 5}));
    }

    /// An app with one document, which has the file `name` in the folder `files` and a change since that only
    /// its recovery copy holds. The path of that file.
    fn app_with_change(recovery: &Path, files: &Path, name: &str) -> (Session, PathBuf) {
        let mut s = app(recovery);
        run(&mut s, "file.new", json!({"width": 50, "height": 50}));
        draw(&mut s);
        let path = files.join(name);
        run(&mut s, "document.save", json!({"path": path}));
        draw(&mut s);
        run(&mut s, "file.recovery.save", json!({}));
        (s, path)
    }

    /// The copies in the folder `recovery`.
    fn copies(recovery: &Path) -> Vec<String> {
        let names = FolderStore::new(recovery).list().unwrap();
        names.iter().filter_map(|name| name.strip_suffix(DOC_EXT)).map(str::to_string).collect()
    }

    /// The copies that `s` lists.
    fn listed(s: &mut Session) -> Vec<String> {
        let reply = run(s, "file.recovery.list", json!({}));
        reply["copies"].as_array().unwrap().iter().map(|copy| copy["file"].as_str().unwrap().to_string()).collect()
    }

    /// The copy of a saved document stays until the folder of its file has been flushed, by the flush that
    /// was late or by the one of a later save. Meanwhile it is not listed.
    #[test]
    fn a_copy_stays_until_the_folder_of_the_saved_file_has_been_flushed() {
        let script = json!({"source": "vc.run('document.save', {});", "name": "save.js"});
        for (command, params) in [("document.save", json!({})), ("script.run", script)] {
            for works in [true, false] {
                let (recovery, files) = (TempDir::new("kept-copies"), TempDir::new("kept-files"));
                let (mut s, _) = app_with_change(&recovery, &files, "doc.vectorcraft");
                let copy = copies(&recovery);
                assert_eq!(copy, listed(&mut s));
                let folder = HeldFolder::new(&files).unwrap();
                run(&mut s, command, params.clone());
                assert!(!s.doc().unwrap().has_unsaved_work(), "{command} saved nothing");
                heartbeat(&mut s);
                assert_eq!((copies(&recovery), listed(&mut s)), (copy.clone(), vec![]), "{command}: the folder has not answered");
                folder.answer(works);
                heartbeat(&mut s);
                assert_eq!(copies(&recovery), if works { vec![] } else { copy }, "{command}: the folder has answered, {works}");
                draw(&mut s);
                run(&mut s, "document.save", json!({}));
                assert_eq!(copies(&recovery), Vec::<String>::new(), "{command}: the folder was flushed for the next save");
            }
        }
    }

    /// A copy kept as the app quits is not offered by the next one while the saved file is on disk, and goes
    /// once the folder has been flushed. It is offered when the older file is there again, as after a power
    /// failure.
    #[test]
    fn a_kept_copy_is_offered_when_the_older_file_is_back() {
        for name in ["doc.vectorcraft", "doc.svg"] {
            for older_is_back in [false, true] {
                let case = format!("{name}, the older file is back: {older_is_back}");
                let (recovery, files) = (TempDir::new("kept-quit"), TempDir::new("kept-quit-files"));
                let (mut s, path) = app_with_change(&recovery, &files, name);
                let (copy, older) = (copies(&recovery), std::fs::read(&path).unwrap());
                let folder = HeldFolder::new(&files).unwrap();
                run(&mut s, "document.save", json!({}));
                forget_all(&mut s);
                drop(s);
                assert_eq!(copies(&recovery), copy, "{case}");
                if older_is_back {
                    std::fs::write(&path, older).unwrap();
                }
                let mut next = app(&recovery);
                assert_eq!(listed(&mut next), if older_is_back { copy } else { vec![] }, "{case}");
                let restored = run(&mut next, "file.recovery.restore", json!({}));
                let offered = usize::from(older_is_back);
                assert_eq!(restored["restored"].as_array().unwrap().len(), offered, "{case}: {restored}");
                folder.answer(true);
                heartbeat(&mut next);
                // A restored document is unsaved work, with a copy of its own.
                assert_eq!((copies(&recovery).len(), listed(&mut next).len()), (offered, offered), "{case}");
            }
        }
    }

    /// The saved file is looked at again for each command. A copy that an earlier list left out is offered once
    /// the older file is back, and then it does not go with the flush of the folder.
    #[test]
    fn a_kept_copy_that_was_left_out_is_offered_once_the_older_file_is_back() {
        for (command, offered) in [("file.recovery.list", "copies"), ("file.recovery.restore", "restored")] {
            let (recovery, files) = (TempDir::new("kept-again"), TempDir::new("kept-again-files"));
            let (mut s, path) = app_with_change(&recovery, &files, "doc.vectorcraft");
            let older = std::fs::read(&path).unwrap();
            let folder = HeldFolder::new(&files).unwrap();
            run(&mut s, "document.save", json!({}));
            drop(s);
            let mut next = app(&recovery);
            assert_eq!((listed(&mut next), copies(&recovery).len()), (vec![], 1), "{command}: the file is as it was saved");
            std::fs::write(&path, older).unwrap();
            let reply = run(&mut next, command, json!({}));
            assert_eq!(reply[offered].as_array().unwrap().len(), 1, "{command}: {reply}");
            folder.answer(true);
            heartbeat(&mut next);
            // A restored document is unsaved work, with a copy of its own.
            assert_eq!((copies(&recovery).len(), listed(&mut next).len()), (1, 1), "{command}: the folder was flushed");
        }
    }

    /// A client that may not read the saved file is not told whether the file is as it was saved: its list
    /// names the copy, also when another client of the same app has read the file before.
    #[test]
    fn a_kept_copy_is_listed_where_the_saved_file_may_not_be_read() {
        use crate::file_access::{AutomationRoots, confine};

        let (recovery, files, other) = (TempDir::new("kept-scope"), TempDir::new("kept-scope-files"), TempDir::new("kept-scope-other"));
        let (mut s, _) = app_with_change(&recovery, &files, "doc.vectorcraft");
        let copy = copies(&recovery);
        let _folder = HeldFolder::new(&files).unwrap();
        run(&mut s, "document.save", json!({}));
        drop(s);
        let mut next = app(&recovery);
        let mut listed_within = |root: &Path| {
            let roots = AutomationRoots::new(&[root], &[]).unwrap();
            confine(roots.as_ref(), || listed(&mut next))
        };
        let lists = [listed_within(&other), listed_within(&files), listed_within(&other), listed_within(&files)];
        assert_eq!(lists, [copy.clone(), vec![], copy, vec![]]);
    }

    /// The images that an SVG file links to are beside the path that it is saved to, which can be a link into
    /// another folder. A save that leaves an image as it is keeps the copy until the image's folder has been
    /// flushed too.
    #[test]
    fn a_copy_stays_until_the_folder_of_an_image_left_as_it_is_has_been_flushed() {
        use std::os::unix::fs::MetadataExt as _;

        let (recovery, files, elsewhere) = (TempDir::new("kept-image"), TempDir::new("kept-image-files"), TempDir::new("kept-image-elsewhere"));
        let mut s = app(&recovery);
        run(&mut s, "file.new", json!({"width": 50, "height": 50}));
        draw(&mut s);
        run(&mut s, "object.rasterize", json!({"ppi": 72}));
        let (file, link) = (elsewhere.join("doc.svg"), files.join("doc.svg"));
        run(&mut s, "document.save", json!({"path": file}));
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let folder = HeldFolder::new(&files).unwrap();
        let mut images = vec![];
        for save in ["the first save", "the next save"] {
            draw(&mut s);
            run(&mut s, "file.recovery.save", json!({}));
            let reply = run(&mut s, "document.save", json!({"path": link, "images": "link"}));
            images.push(std::fs::metadata(reply["linked"][0].as_str().unwrap()).unwrap().ino());
            heartbeat(&mut s);
            assert_eq!(copies(&recovery).len(), 1, "{save}: the folder of the image has not answered");
        }
        assert_eq!(images[0], images[1], "the next save left the image as it is");
        folder.answer(true);
        heartbeat(&mut s);
        assert_eq!(copies(&recovery), Vec::<String>::new());
    }

    /// A job that is not done can write newer, unsaved work over a copy that was kept since the job was made.
    /// That copy does not go with the flush of the folder, and it is offered after a crash.
    #[test]
    fn newer_work_written_over_a_kept_copy_is_offered() {
        let (recovery, files) = (TempDir::new("kept-newer"), TempDir::new("kept-newer-files"));
        let (mut s, _) = app_with_change(&recovery, &files, "doc.vectorcraft");
        draw(&mut s);
        let store = recovery::store(&s).unwrap();
        let (unfinished, _) = recovery::jobs(&mut s, &store).unwrap();
        let folder = HeldFolder::new(&files).unwrap();
        run(&mut s, "document.save", json!({}));
        draw(&mut s);
        let (newer, _) = recovery::jobs(&mut s, &store).unwrap();
        let file = newer[0].file.clone();
        assert_eq!(file, unfinished[0].file, "the newer job writes over the copy");
        newer[0].write().unwrap();
        folder.answer(true);
        heartbeat(&mut s);
        drop((s, unfinished, newer));
        assert_eq!(listed(&mut app(&recovery)), [file]);
    }

    /// The recovery folder can change before that job is done. The copy in the folder from before stays then,
    /// as it may be the only one with the newer work, unless that was saved meanwhile.
    #[test]
    fn newer_work_written_over_a_kept_copy_stays_when_the_recovery_folder_changes() {
        for saved_meanwhile in [false, true] {
            let (recovery, files) = (TempDir::new("kept-moved"), TempDir::new("kept-moved-files"));
            let (mut s, _) = app_with_change(&recovery, &files, "doc.vectorcraft");
            draw(&mut s);
            let store = recovery::store(&s).unwrap();
            let (unfinished, _) = recovery::jobs(&mut s, &store).unwrap();
            let folder = HeldFolder::new(&files).unwrap();
            run(&mut s, "document.save", json!({}));
            draw(&mut s);
            let (newer, _) = recovery::jobs(&mut s, &store).unwrap();
            let file = newer[0].file.clone();
            assert_eq!(file, unfinished[0].file, "the newer job writes over the copy");
            newer[0].write().unwrap();
            if saved_meanwhile {
                run(&mut s, "document.save", json!({}));
            }
            let elsewhere = TempDir::new("kept-moved-elsewhere");
            s.prefs.recovery_folder = elsewhere.to_str().unwrap().to_string();
            for job in newer {
                job.finish(&mut s);
            }
            drop(unfinished);
            folder.answer(true);
            heartbeat(&mut s);
            drop(s);
            let offered = if saved_meanwhile { vec![] } else { vec![file] };
            assert_eq!(listed(&mut app(&recovery)), offered, "saved meanwhile: {saved_meanwhile}");
        }
    }

    /// A copy that is written only after its document was saved is kept as well, and the next launch does not
    /// offer it while the saved file is on disk.
    #[test]
    fn a_copy_written_after_the_save_is_kept() {
        let (recovery, files) = (TempDir::new("kept-late"), TempDir::new("kept-late-files"));
        let (mut s, _) = app_with_change(&recovery, &files, "doc.vectorcraft");
        draw(&mut s);
        let store = recovery::store(&s).unwrap();
        let (jobs, _) = recovery::jobs(&mut s, &store).unwrap();
        let folder = HeldFolder::new(&files).unwrap();
        run(&mut s, "document.save", json!({}));
        let copy = copies(&recovery);
        for job in jobs {
            job.write().unwrap();
            job.finish(&mut s);
        }
        drop(s);
        let mut next = app(&recovery);
        assert_eq!((copies(&recovery), copy.len(), listed(&mut next)), (copy, 1, vec![]));
        folder.answer(true);
        heartbeat(&mut next);
        assert_eq!(copies(&recovery), Vec::<String>::new());
    }

    /// An app with one library, which is in the folder `libraries` and has a graphic for each of `linked`. The
    /// graphics whose entry is `true` have a linked file. The ids of the graphics.
    fn app_with_graphics<const N: usize>(recovery: &Path, libraries: &Path, linked: [bool; N]) -> (Session, [Value; N]) {
        let mut s = app(recovery);
        s.libraries.set_dir(Some(libraries.to_str().unwrap().to_string()));
        run(&mut s, "library.create", json!({"name": "Brand"}));
        run(&mut s, "file.new", json!({"width": 50, "height": 50}));
        let mut width = 20;
        let graphics = linked.map(|linked| {
            // A library has no two graphics with the same art.
            width += 1;
            let shape = run(&mut s, "shape.rectangle", json!({"x": 0, "y": 0, "width": width, "height": 20}))["id"].clone();
            let graphic = run(&mut s, "library.add", json!({"kind": "graphic", "ids": [shape]}))["id"].clone();
            if linked {
                run(&mut s, "library.use", json!({"kind": "graphic", "item": graphic, "place": "linked"}));
            }
            graphic
        });
        run(&mut s, "file.close", json!({}));
        (s, graphics)
    }

    /// Opens the library graphic `graphic` to edit and makes a change that only its recovery copy holds.
    fn change_graphic(s: &mut Session, graphic: &Value) {
        run(s, "library.editGraphic", json!({"item": graphic}));
        draw(s);
        run(s, "file.recovery.save", json!({}));
    }

    /// An app with a graphic of the one library in the folder `libraries` open to edit, which has a change that
    /// only its recovery copy holds.
    fn app_with_changed_graphic(recovery: &Path, libraries: &Path) -> Session {
        let (mut s, [graphic]) = app_with_graphics(recovery, libraries, [false]);
        change_graphic(&mut s, &graphic);
        s
    }

    /// The copy kept for a document saved into a library is not offered by the next launch while the library's
    /// file is as it was saved.
    #[test]
    fn a_copy_kept_for_a_library_is_offered_when_the_older_file_is_back() {
        for older_is_back in [false, true] {
            let (recovery, libraries) = (TempDir::new("kept-graphic"), TempDir::new("kept-graphic-files"));
            let mut s = app_with_changed_graphic(&recovery, &libraries);
            let copy = copies(&recovery);
            let mut entries = std::fs::read_dir(&*libraries).unwrap().map(|entry| entry.unwrap().path());
            let library = entries.find(|path| path.extension().is_some_and(|ext| ext == crate::cmd::library::LIBRARY_EXT)).unwrap();
            let older = std::fs::read(&library).unwrap();
            let _folder = HeldFolder::new(&libraries).unwrap();
            run(&mut s, "document.save", json!({}));
            drop(s);
            if older_is_back {
                std::fs::write(&library, older).unwrap();
            }
            assert_eq!(listed(&mut app(&recovery)), if older_is_back { copy } else { vec![] }, "the older file is back: {older_is_back}");
        }
    }

    /// A document saved into a library keeps its copy until the folder of the library has been flushed. A
    /// flush that fails does not fail that save.
    #[test]
    fn a_copy_stays_until_the_folder_of_the_library_has_been_flushed() {
        for fails in [false, true] {
            let (recovery, libraries) = (TempDir::new("kept-library"), TempDir::new("kept-library-files"));
            let mut s = app_with_changed_graphic(&recovery, &libraries);
            let copy = copies(&recovery);
            let folder = HeldFolder::new(&libraries).unwrap();
            if fails {
                folder.answer(true);
                vectorcraft_format::fail_next_folder_flush();
            }
            run(&mut s, "document.save", json!({}));
            assert!(!s.doc().unwrap().has_unsaved_work(), "the library was saved");
            assert_eq!((copies(&recovery), copy.len()), (copy.clone(), 1), "fails: {fails}");
            folder.answer(true);
            heartbeat(&mut s);
            assert_eq!(copies(&recovery), if fails { copy } else { vec![] }, "fails: {fails}");
        }
    }

    /// A save of a graphic writes its linked file as well, into a folder of its own. The next launch offers the
    /// kept copy when that file is the older one again, although the library is as it was saved.
    #[test]
    fn a_copy_kept_for_a_graphic_is_offered_when_its_older_linked_file_is_back() {
        for older_is_back in [false, true] {
            let (recovery, libraries) = (TempDir::new("kept-linked"), TempDir::new("kept-linked-files"));
            let (mut s, [graphic]) = app_with_graphics(&recovery, &libraries, [true]);
            change_graphic(&mut s, &graphic);
            let links = libraries.join("Linked Graphics");
            let linked = std::fs::read_dir(&links).unwrap().next().unwrap().unwrap().path();
            let (copy, older) = (copies(&recovery), std::fs::read(&linked).unwrap());
            let _folder = HeldFolder::new(&links).unwrap();
            run(&mut s, "document.save", json!({}));
            assert_ne!(std::fs::read(&linked).unwrap(), older, "the save wrote the linked file");
            drop(s);
            if older_is_back {
                std::fs::write(&linked, older).unwrap();
            }
            assert_eq!(listed(&mut app(&recovery)), if older_is_back { copy } else { vec![] }, "the older file is back: {older_is_back}");
        }
    }

    /// The copy of a graphic waits for the folder of its linked file, also after the next save of the library: of
    /// another graphic, or of this one with a change that leaves the linked file as it is.
    #[test]
    fn a_copy_stays_until_the_folder_of_the_linked_file_has_been_flushed() {
        for another in [false, true] {
            let (recovery, libraries) = (TempDir::new("kept-links"), TempDir::new("kept-links-files"));
            let (mut s, [graphic, other]) = app_with_graphics(&recovery, &libraries, [true, false]);
            change_graphic(&mut s, &graphic);
            let copy = copies(&recovery);
            let links = HeldFolder::new(&libraries.join("Linked Graphics")).unwrap();
            let library = HeldFolder::new(&libraries).unwrap();
            library.answer(true);
            run(&mut s, "document.save", json!({}));
            if another {
                change_graphic(&mut s, &other);
            } else {
                // A graphic does not keep the ruler units.
                run(&mut s, "document.setUnits", json!({"units": "pixels"}));
            }
            run(&mut s, "document.save", json!({}));
            assert_eq!((copies(&recovery), copy.len()), (copy, 1), "another graphic: {another}: the folder has not answered");
            links.answer(true);
            heartbeat(&mut s);
            assert_eq!(copies(&recovery), Vec::<String>::new(), "another graphic: {another}: the folder has answered");
        }
    }
}
