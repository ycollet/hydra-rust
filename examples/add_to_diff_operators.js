osc(12)
  .add(shape(3).scale(0.4).luma())
  .out()

osc(12)
  .blend(shape(3).scale(0.5).luma(), 0.5)
  .out()

osc(12)
  .sub(shape(3).scale(0.5).luma())
  .out()

osc(12)
  .mult(shape(3).scale(0.5).luma())
  .out()

osc(12)
  .diff(shape(3).scale(0.5).luma())
  .out()

