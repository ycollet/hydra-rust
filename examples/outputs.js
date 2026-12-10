// Intermediate 4: three outputs mixed into a fourth, which is the one shown.
// Copyright (c) the Super Hydra authors. MIT licence.
// Try: change render(o3) to render(o1) to see one input on its own.
osc(12, 0.1, 0.5).out(o0)
noise(4, 0.2).out(o1)
shape(3, 0.4).rotate(0, 0.2).out(o2)
src(o0).mult(src(o1)).diff(src(o2)).out(o3)
render(o3)
