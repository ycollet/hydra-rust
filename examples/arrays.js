// Intermediate 5: arrays step through values over time.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: remove .smooth() to jump between values, or change fast(0.5) to fast(2).
shape([3, 4, 5, 6].fast(0.5), 0.3, 0.02)
  .rotate([0, 0.8, 1.6].smooth().ease('easeInOutCubic'))
  .color([1, 0.2].fast(0.25), 0.5, [0.2, 1].offset(0.5))
  .out(o0)
