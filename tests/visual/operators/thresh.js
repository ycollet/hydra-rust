setResolution(256, 256)
speed = 0
hush()
gradient(0).thresh(0.5, 0.04).out(o0)
render(o0)
