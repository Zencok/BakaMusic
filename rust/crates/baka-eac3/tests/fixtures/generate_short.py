"""Generate synthetic short E-AC-3 programme/dependent fixtures.

Adapted from OpenJOC tests/syncframe.rs short_mono_frame_with_dialnorm,
Apache-2.0, revision a4ed13b8f48d7350bb100d1903f895944d4f862f.
Zero-allocated mantissas are a syntax/TDAC grouping fixture, not programme media.
"""
from pathlib import Path


def frame(dependent, convsync):
    bits = []

    def push(value, width):
        bits.extend((value >> shift) & 1 for shift in reversed(range(width)))

    for value, width in [(0x0B77, 16), (int(dependent), 2), (0, 3),
                         (255, 11), (0, 2), (0, 2), (1, 3), (0, 1),
                         (16, 5), (31, 5), (0, 1)]:
        push(value, width)
    if dependent:
        push(1, 1)
        push(0x8000, 16)  # L; independent mono is C.
    push(0, 1)  # mixing metadata
    push(0, 1)  # information metadata
    if not dependent:
        push(int(convsync), 1)
    push(0, 1)  # addbsi
    push(0, 2)  # frame SNR strategy
    push(0, 1)  # transient processing
    push(0, 7)  # compact flags
    push(1, 2)  # D15 exponent strategy
    if not dependent:
        push(0, 1)  # converter exponent strategy
    for value, width in [(0, 6), (0, 4), (0, 1), (0, 1), (0, 6), (15, 4)]:
        push(value, width)
    for _ in range(24):
        push(62, 7)
    push(0, 2)
    push(0, 1)
    bits.extend([0] * (4096 - len(bits)))
    return bytes(sum(bits[start + bit] << (7 - bit) for bit in range(8))
                 for start in range(0, 4096, 8))


here = Path(__file__).parent
(here / "short-mono.eac3").write_bytes(b"".join(frame(False, i == 0) for i in range(6)))
(here / "short-dependent.eac3").write_bytes(b"".join(
    frame(False, i == 0) + frame(True, False) for i in range(6)))
