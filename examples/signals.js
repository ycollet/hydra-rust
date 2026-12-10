// Intermediate 6: built-in values. The mouse moves the pattern, and the tempo sets its pulse.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change bpm to 90, or speed to 0.5 to slow every clock down.
bpm = 120
speed = 1
osc(() => 10 + mouse.x / width * 40, 0.1, 1)
  .kaleid(4)
  .scale(() => 1 + Math.sin(time * Math.PI * bpm / 60) * 0.1)
  .scrollY(() => mouse.y / height)
  .out(o0)
