# Create Font glyph assignment

Create Font assigns selected artboards to Unicode characters in document
order. It checks for duplicate mappings and renames the artboards in one
undo step. The drawing uses artboard names for glyph mapping.
With fixed spacing, the assignment checks advances when artboard names or mapped characters change.
A changed assignment can save fitted spacing with the glyph mapping in one undo step.
The result lists unfinished glyphs whose fitted advances the assignment could not check.
