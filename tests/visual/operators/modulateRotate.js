setResolution(256, 256)
speed = 0
hush()
osc(12, 0, 1).modulateRotate(gradient(0), 1.5, 0.2).out(o0)
render(o0)
