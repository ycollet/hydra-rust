setResolution(256, 256)
speed = 0
hush()
gradient(0).mult(shape(4, 0.3, 0.01), 1).out(o0)
render(o0)
