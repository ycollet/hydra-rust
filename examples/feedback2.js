// Base layer
var base = osc(20, 0.05, 1.5)
  .color(0.8, 0.2, 1.0)
  .rotate(() => time * 0.1)
  .modulate(noise(2, 0.3), 0.3)

// Feedback layer
var feedback = src(o0)
  .scale(1.01)
  .rotate(0.002)
  .color(0.95, 0.95, 0.95)

// Combine and output
base.blend(feedback, 0.5).out(o0)

