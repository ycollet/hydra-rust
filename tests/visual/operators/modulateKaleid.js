setResolution(256, 256)
speed = 0
hush()
// Add a radial offset to the modulation gradient.
osc(12, 0, 1).modulateKaleid(gradient(0).brightness(0.25), 8).out(o0)
render(o0)
