# Turned Rasterize images stay turned when art is expanded or flattened

A Transform effect listed after a Rasterize effect turns the image that Rasterize makes, with its pixel grid. Three places now show the same turned image as the canvas.

- Expand Appearance and files that get images for raster effects keep the turned grid when a shadow, a glow, a blur or another raster effect is listed before the Rasterize. The image is made of the art with those effects, and the Transform effects then place it. An object whose image no Transform effect places gets the same image as before. When a raster effect is listed between the Rasterize and the Transform, the object still gets an upright image.
- Pathfinder and Vector Bevel do nothing on a symbol instance. An instance with one of them anywhere in its list now has its Rasterize image turned, scaled and copied, like the group that Break Link to Symbol makes of it. This holds on the canvas, in exports and in Expand Appearance.
- Object > Expand of a gradient or pattern fill keeps the Transform effects live when they turn or shear the image, on a group that holds the expanded art. Each effect gets a move that gives it the reference point it had on the object, and Random is off with the values it gave. When every place of the image is upright, the art itself is transformed once for each place, without the Transform effects, and its Rasterize effect takes the mean scale. That is described in `expand-in-the-image-of-a-rasterize.md`.

Tests: `crates/engine-tests-paint/src/tests/objexpand.rs`, `crates/engine-tests-files/src/tests/rastersettings.rs` and `crates/render/src/tests/artroots.rs`.
