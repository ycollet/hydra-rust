// Basic 3: soft noise cut into bands of flat colour.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: raise 3 for finer detail, or change posterize(4) to posterize(2).
noise(3, 0.15)
  .color(0.4, 0.8, 1)
  .posterize(4, 0.8)
  .out(o0)
