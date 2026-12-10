// Intermediate 2: functions as arguments. Hydra calls them again on every frame.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change Math.sin to Math.cos, or the 0.5 speed factor to 2.
let turns = 0
osc(30, 0.05, 1.2)
  .rotate(() => (turns += 0.002))
  .scale(() => 1 + Math.sin(time * 0.5) * 0.3)
  .out(o0)
