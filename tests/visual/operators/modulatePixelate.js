setResolution(256, 256)
speed = 0
hush()
osc(12, 0, 1).modulatePixelate(gradient(0), 12, 4).out(o0)
render(o0)
