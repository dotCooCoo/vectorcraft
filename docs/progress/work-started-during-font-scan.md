# Work started while the installed fonts are read for the first time

In the desktop app, a plug-in filter that runs in the background waits until the type of its document is laid out in the
installed fonts. The progress window shows `Loading fonts…` meanwhile. The filter is then given the objects it was started
on as they are laid out, and its output applies. An edit, another selection or Cancel ends the wait. When the document has
no type, no placed documents that can hold type, and no font names still to look up, the filter starts at once and the
document keeps its revision when fonts change.

On the web, type is laid out in the fonts that the app has before a filter starts. The filter is given the objects it was
started on there too, also when the Type tool's caret moves to another frame. In both apps, a filter that reads the active
layer does not start when the caret moves to another layer.

The handlers of script palettes do not run until the fonts are read when an open document has type, so they read the final
bounds of that type. An event from the window waits in line. A `script.palette.event` request waits before its event goes
in line, so it can time out first.

Type that is laid out again is no longer taken for an edit in these places:

- A file picked in Font Studio and a folder picked for a paired PDF export are used.
- Auto Space and Kern saves the kerning it made, unless the type moved onto a glyph artboard or off one.
- Picking the color of a freeform gradient's point, or the color that Image Trace ignores, goes on.
- Retype keeps its result and its scan mode when the type lies beside the selected objects.
- A Replace that fails selects the earlier objects again.
