// Intermediate 1: noise bends a voronoi pattern, then a kaleidoscope folds it.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change 0.3 to 1 for a stronger bend, or kaleid(5) to kaleid(12).
voronoi(6, 0.4, 0.2)
  .modulate(noise(2, 0.1), 0.3)
  .kaleid(5)
  .color(0.9, 0.4, 1)
  .out(o0)
