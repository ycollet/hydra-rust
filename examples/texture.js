// Advanced 2: a texture that tiles without seams. In the app, choose "Wrap: seamless" and 3x3.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change scale(0.5) to scale(0.25). Export it with `hydra render texture.js --tile`.
voronoi(4, 0.2, 0.4)
  .modulate(noise(3, 0.1), 0.15)
  .add(osc(4, 0.05, 1).scale(0.5), 0.3)
  .color(0.6, 0.9, 0.7)
  .out(o0)
