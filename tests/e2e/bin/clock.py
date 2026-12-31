"""Vídeo 1280x720 (yuv420p) em que cada quadro carrega, em 16 blocos preto/branco, a hora em ms."""
import random
import sys
import time

W, H, BAR = 1280, 720, 64
fps = int(sys.argv[1])
rnd = random.Random(1)
# Textura que anda a cada quadro, para o encoder ter o que comprimir
row = bytes(b for _ in range(W // 4) for b in [rnd.randrange(60, 190)] * 4)
rows = [(row[k * 4 :] + row[: k * 4]) for k in range(W // 4)]
chroma = bytes([128]) * (W * H // 2)
black, white = bytes([16]) * 80, bytes([235]) * 80
body = [b"".join(rows[(n * 2 + y // 8 * 5) % len(rows)] for y in range(H - BAR)) for n in range(32)]

out = sys.stdout.buffer
start, n = time.perf_counter(), 0
try:
    while True:
        wait = start + n / fps - time.perf_counter()
        if wait > 0:
            time.sleep(wait)
        ms = int(time.time() * 1000) & 0xFFFF
        line = b"".join(white if ms >> bit & 1 else black for bit in range(16))
        out.write(line * BAR + body[n % 32] + chroma)
        out.flush()
        n += 1
except BrokenPipeError:
    pass
