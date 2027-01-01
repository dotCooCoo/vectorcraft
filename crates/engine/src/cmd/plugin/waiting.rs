//! A filter run that is asked for before its document is laid out in the fonts it is drawn with.

use serde_json::{Value, json};
use vectorcraft_doc::NodeId;

use super::FilterRun;
use crate::cmd::{Result, ids_param};
use crate::{DocState, Session};

/// Whether a [`WaitingRun`] can start ([`WaitingRun::prepare`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Its document is laid out in the fonts it is drawn with, and the run is on it ([`WaitingRun::into_run`]).
    Now,
    /// The type of its document cannot be laid out yet.
    NotYet,
    /// Its document, the selection there, its scope or its plug-in changed since it was asked for, or an
    /// object it was asked for is gone after type was laid out.
    Never,
}

/// A filter run that starts once its document is laid out: as soon as [`Session::try_finish_fonts`] can do
/// that ([`WaitingRun::prepare`]), or right after [`Session::finish_fonts`] ([`WaitingRun::follow_layout`]).
/// The plug-in is then given the requested objects or scope in the new layout.
pub struct WaitingRun {
    /// The run as last prepared, with the files that a person picked for it.
    run: FilterRun,
    /// The command it was asked for with: `plugin.run` or a plug-in command.
    command: String,
    /// The params of that command.
    params: Value,
    /// The objects it was asked for that the document had: those that `ids` names, or else the
    /// selected ones.
    asked: Vec<NodeId>,
    /// The document it was asked for on ([`asked_on`]).
    document: (u64, u64),
}

/// Identifies document `st` and its changes other than type laid out again.
fn asked_on(st: &DocState) -> (u64, u64) {
    (st.uid, st.revision_but_for_type())
}

impl WaitingRun {
    /// Prepares the run that `plugin.run`'s params `params` ask for on the active document.
    pub fn new(s: &Session, params: Value) -> Result<WaitingRun> {
        WaitingRun::new_for(s, "plugin.run", params)
    }

    /// [`WaitingRun::new`] for command `c`: `plugin.run` or a plug-in command ([`FilterRun::prepare_for`]).
    pub fn new_for(s: &Session, c: &str, params: Value) -> Result<WaitingRun> {
        let run = FilterRun::prepare_for(s, c, &params)?;
        let st = s.doc()?;
        let mut asked = ids_param(&params, "ids", c)?.unwrap_or_else(|| st.selection.objects.clone());
        // An ID that names nothing now could name an object added when type is laid out.
        asked.retain(|id| st.doc.node(*id).is_some());
        Ok(WaitingRun { run, command: c.to_string(), params, asked, document: asked_on(st) })
    }

    /// The run as last prepared.
    pub fn run(&self) -> &FilterRun {
        &self.run
    }

    /// Can it still start: is the active document the one it was asked for on, its art, its selection
    /// and its scope unchanged, and the plug-in still installed as it was? Type laid out again
    /// meanwhile is no change, nor is another current layer for a run on the whole document.
    pub fn current(&self, s: &Session) -> bool {
        self.run.installed() && s.active().is_some_and(|st| asked_on(st) == self.document && self.run.same_input_scope(st))
    }

    /// Lays the document out in the fonts it is drawn with, unless work under way holds its type, and
    /// prepares the run for the new layout ([`WaitingRun::follow_layout`]).
    pub fn prepare(&mut self, s: &mut Session) -> Result<Ready> {
        if !self.current(s) {
            return Ok(Ready::Never);
        }
        if !s.try_finish_fonts()? {
            return Ok(Ready::NotYet);
        }
        Ok(if self.follow_layout(s)? { Ready::Now } else { Ready::Never })
    }

    /// Prepares the run again after type was laid out, when that changed the document → whether it can
    /// start. The run is given the files that a person picked for it. An unscoped run keeps the objects
    /// it was asked for and stops if any are gone. A scoped run stops if its scope is another one now.
    /// What the plug-in adds goes where new objects go in the new layout.
    pub fn follow_layout(&mut self, s: &mut Session) -> Result<bool> {
        let scoped = self.run.has_scoped_input();
        let st = s.doc()?;
        // Layout can move the Type tool's caret to a frame outside the requested scope.
        if !self.run.same_input_scope(st) {
            return Ok(false);
        }
        if !scoped && self.asked.iter().any(|id| st.doc.node(*id).is_none()) {
            return Ok(false);
        }
        if self.run.current(s) {
            return Ok(true);
        }

        let mut params = self.params.clone();
        if !scoped {
            params["ids"] = json!(self.asked.iter().map(|id| id.0).collect::<Vec<_>>());
        }
        self.run.hand_files(s);
        let run = FilterRun::prepare_for(s, &self.command, &params);
        s.clear_plugin_files();
        self.run = run?;
        Ok(true)
    }

    /// Takes the run as last prepared.
    pub fn into_run(self) -> FilterRun {
        self.run
    }
}
