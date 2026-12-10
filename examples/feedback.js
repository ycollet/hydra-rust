// Intermediate 3: feedback. The output reads its own last frame, so a moving shape leaves trails.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change 1.02 to 1.1 to push trails outwards faster, or 0.92 to 0.7 for shorter trails.
shape(6, 0.06, 0.01)
  .scrollX(0.25)
  .rotate(0, 1)
  .color(1, 0.3, 0.6)
  .add(src(o0).scale(1.02).color(0.92, 0.88, 0.96))
  .out(o0)
