// Basic 2: a grid of coloured squares that drifts sideways.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change 4 to 3 for triangles, or repeat(4, 3) to repeat(8, 6).
shape(4, 0.35, 0.02)
  .repeat(4, 3)
  .color(1, 0.55, 0.2)
  .scrollX(0, 0.05)
  .out(o0)
