Create Font checks coverage for preset character sets and adds missing glyph artboards in one undo step.
Automation can plan missing glyph artboards with `document.planMissingFontArtboards` and add them with `command.batch`.
The planner can use separate open regions when the artboards do not fit as a grid.
It keeps new artboards clear of visible artwork on the pasteboard.
