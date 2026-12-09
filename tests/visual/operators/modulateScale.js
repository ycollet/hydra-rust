setResolution(256, 256)
speed = 0
hush()
shape(4, 0.3, 0.01).modulateScale(gradient(0), 0.5, 1).out(o0)
render(o0)
