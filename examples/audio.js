// Advanced 1: shapes that react to the microphone. Bass grows the shape, treble spins it.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change setSmooth(0.6) to 0.9 for calmer motion. Without a microphone, the shape stays still.
a.setBins(4)
a.setSmooth(0.6)
a.show()

shape(5, () => 0.2 + a.fft[0] * 0.5, 0.02)
  .color(0.9, () => 0.3 + a.fft[1], () => 0.5 + a.onset * 0.5)
  .rotate(0, () => a.fft[3] * 2)
  .modulate(osc(8, 0.1), () => a.fft[2] * 0.3)
  .out(o0)
