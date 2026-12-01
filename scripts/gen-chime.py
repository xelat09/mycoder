#!/usr/bin/env python3
"""Generate the notification sounds (`assets/sounds/`).

mycoder's sounds are **synthesized, not recorded**, for two reasons:

- The rights are entirely our own (no explanation needed for AGPL distribution, and no growth of `THIRD_PARTY_NOTICES.md`).
- They can be retuned later. If a sound seems too high or too long, just change the numbers in this file and regenerate.

The engine is **additive synthesis with a vocal-tract model**. What made the first version sound like a cat was not the
pitch trajectory it happened to use, but these four things (the first version missed all of them and sounded like a dog whining):

1. **The fundamental frequency must sit in the cat range** (around 900–1300 Hz). Below 600 Hz it drifts toward a dog bark.
2. **The "nya" attack falls from a high F2** ([ɲ] = palatal consonant). Raise it and the sound becomes a drawn-out "meow".
3. **Do not hold a flat tone**. A smooth sustained note is exactly a dog whine.
4. **Roughness** (irregular amplitude wobble). Adding sine waves alone is too smooth to sound like a living creature.

    python3 scripts/gen-chime.py                # write the bundled sounds
    python3 scripts/gen-chime.py --candidates   # write candidates to /tmp for listening

Output: `assets/sounds/<voice>-<scene>.wav`
  voice = nya (short "nya!", default) / nyaan (drawn-out "nyaa") / mew (kitten chirp)
  scene = done (turn complete, single call) / waiting (awaiting input, two-call beckoning)
Dependency: numpy only (written with the standard `wave` module). Not needed for builds; only when regenerating sounds.
"""

from pathlib import Path
import sys
import wave

import numpy as np

RATE = 44100
OUT_DIR = Path(__file__).resolve().parent.parent / "assets" / "sounds"

# A cat's vocal tract is about half as long as a human's, so the formants land around twice the human vowel values.
# Each keyframe is (position 0..1, fundamental Hz, (F1, F2, F3), mouth opening 0..1).
# Mouth opening controls both volume and **whether high harmonics survive**: closing it yields a muffled, nasal tone.

# The raw material for the short "nya!": closed nasal [ɲ] (high F2) → open [a] → closed again, one round trip.
# What actually plays is NYA, pitched up 1.2x (the factor was chosen by ear).
MEOW = [
    (0.00, 780, (360, 2900, 3600), 0.15),
    (0.12, 1000, (1050, 2050, 3200), 1.00),
    (0.42, 1080, (980, 1850, 3100), 0.90),
    (0.72, 920, (700, 1450, 3000), 0.50),
    (1.00, 800, (480, 1150, 2900), 0.08),
]

# A kitten's chirp. The mouth barely closes (no nasal ending), so the tail stays light.
CHIRP = [
    (0.00, 980, (420, 3000, 3800), 0.35),
    (0.20, 1240, (1100, 2400, 3600), 1.00),
    (0.60, 1300, (1000, 2200, 3500), 0.90),
    (1.00, 1020, (700, 1700, 3300), 0.40),
]


def shift(frames, f0=1.0, formant=1.0, open_scale=1.0):
    """Transpose all voice keyframes. When pitching up, **raise the formants too** —
    otherwise the vocal tract no longer matches a small body and the result sounds like an unnaturally high-pitched adult cat."""
    return [
        (pos, base * f0, tuple(f * formant for f in formants), min(1.0, opening * open_scale))
        for pos, base, formants, opening in frames
    ]


# The bundled voices. The factors were chosen after listening to two rounds of eight candidates each (`--candidates`, JOURNAL 2026-09-14).
NYA = shift(MEOW, f0=1.20, formant=1.06)   # F0 940-1300Hz
MEW = shift(CHIRP, f0=1.20, formant=1.06)  # F0 1180-1560Hz

# Attack and release as fractions of duration. A long release on a short sound leaves only a tail and
# kills the crisp "nya!" cut, so keep these in sync whenever you change the duration.
ATTACK_RATIO = 0.048
RELEASE_RATIO = 0.28
ROUGHNESS = 0.22


def track(frames, index, time, duration):
    """Linearly interpolate the index-th keyframe value over time."""
    positions = [pos for pos, *_ in frames]
    values = [
        frame[1] if index == "f0" else (frame[3] if index == "open" else frame[2][index])
        for frame in frames
    ]
    return np.interp(time / duration, positions, values)


def wobble(length, rng, hz, depth):
    """Smooth random wobble. A living voice sounds mechanical with periodic vibrato alone."""
    span = max(1, int(RATE / hz))
    noise = rng.standard_normal(length + span * 2)
    kernel = np.hanning(span * 2 + 1)
    smooth = np.convolve(noise, kernel / kernel.sum(), mode="same")[:length]
    peak = np.max(np.abs(smooth)) or 1.0
    return smooth / peak * depth


def voice(frames, duration, harmonics=16, widths=(280, 450, 700), rolloff=1.0,
          vibrato_hz=6.5, vibrato_depth=0.012, jitter=0.010, damping=0.5,
          attack=0.030, release=0.16, breath=0.012, roughness=0.0, subharmonic=0.0,
          seed=7):
    """Render the keyframes as audio. This is where the vocal tract (formants) and mouth opening become a waveform.

    harmonics: number of overtones. rolloff: slope of the glottal source (1/h**rolloff; higher is softer).
    damping: how strongly high overtones are killed when the mouth closes (nasalization).
    attack/release: seconds. roughness: irregular amplitude wobble (vocal roughness).
    subharmonic: amount of half the fundamental added (a subharmonic common in cat calls adds body and grit).
    """
    rng = np.random.default_rng(seed)
    length = int(duration * RATE)
    time = np.arange(length) / RATE

    base = track(frames, "f0", time, duration)
    base = base * (1 + vibrato_depth * np.sin(2 * np.pi * vibrato_hz * time))
    base = base * (1 + wobble(length, rng, 14.0, jitter))
    opening = np.clip(track(frames, "open", time, duration), 0.0, 1.0)
    formants = [track(frames, index, time, duration) for index in (0, 1, 2)]

    # The frequency moves, so integrate the phase (sin(2πft) would produce discontinuities)
    phase = 2 * np.pi * np.cumsum(base) / RATE
    tone = np.zeros(length)
    orders = list(range(1, harmonics + 1))
    if subharmonic:
        orders.insert(0, 0.5)
    for harmonic in orders:
        partial = base * harmonic
        weight = np.zeros(length)
        for center, width in zip(formants, widths):
            weight += np.exp(-(((partial - center) / width) ** 2))
        weight *= 1.0 / harmonic**rolloff
        # The more the mouth closes, the more upper overtones vanish (nasal tone). Keep the fundamental.
        weight *= np.exp(-damping * (1.0 - opening) * max(harmonic - 1, 0))
        weight[partial > RATE * 0.45] = 0.0
        if harmonic < 1:
            weight *= subharmonic
        tone += weight * np.sin(harmonic * phase)

    # Roughness. Without it, a living voice collapses into a "smooth sustained tone" — a dog whine.
    if roughness:
        tone *= 1.0 + roughness * wobble(length, rng, 95.0, 1.0)

    envelope = 0.30 + 0.70 * opening
    envelope *= np.clip(time / attack, 0, 1)
    envelope *= np.clip((duration - time) / release, 0, 1) ** 1.5
    tone *= envelope
    # Breath component. Mixing it with the same envelope reduces the synthetic feel (too much becomes a hiss, so keep it thin).
    if breath:
        air = wobble(length, rng, 2600.0, 1.0) * opening * envelope
        tone += air * breath * (np.max(np.abs(tone)) or 1.0)
    return tone


def call(frames, duration, seed=7, **overrides):
    """A single call. Scale attack and release with duration (ATTACK_RATIO / RELEASE_RATIO)."""
    options = dict(
        roughness=ROUGHNESS,
        attack=duration * ATTACK_RATIO,
        release=duration * RELEASE_RATIO,
        seed=seed,
    )
    options.update(overrides)
    return voice(frames, duration, **options)


def overlay(parts, total):
    """Overlay (start second, waveform) pairs."""
    track_out = np.zeros(int(total * RATE))
    for start, wave_data in parts:
        offset = int(start * RATE)
        end = min(offset + len(wave_data), len(track_out))
        track_out[offset:end] += wave_data[: end - offset]
    return track_out


def calling(frames, duration, gap=0.04, **overrides):
    """Two-call beckoning (waiting for input). A shape distinguishable by ear from the single completion call.

    The second call uses a different random seed and is slightly quieter — repeating the same waveform twice sounds like a machine loop.
    """
    second = duration + gap
    return overlay([
        (0.0, call(frames, duration, **overrides)),
        (second, call(frames, duration, seed=11, **overrides) * 0.9),
    ], second + duration)


def write(name, samples, directory=None):
    """Write 16-bit mono audio normalized to -3 dBFS peak (keep it modest: this is a notification sound)."""
    peak = np.max(np.abs(samples)) or 1.0
    data = (samples / peak * 0.707 * 32767).astype(np.int16)
    path = (directory or OUT_DIR) / name
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(data.tobytes())
    print(f"{path.name}  {len(data) / RATE:.2f}s  {path.stat().st_size}B")
    return path


# ── Candidates (`--candidates`) ─────────────────────────────────────────────
# Prototypes for listening. Write to /tmp, listen, then promote the chosen numbers into the constants above.
# Edit this block again for the next tuning round (guessing on paper has failed twice).
CANDIDATES = [
    (f"{index}-{round(duration * 1000):03d}ms", f"nya! · {round(duration * 1000)}ms",
     NYA, duration, {})
    for index, duration in enumerate([0.12, 0.15, 0.18, 0.21, 0.25, 0.30, 0.36, 0.45], start=1)
]


def write_candidates():
    """Write candidates to /tmp (they are not committed to the repository)."""
    out = Path("/tmp/mycoder-cat-candidates")
    out.mkdir(parents=True, exist_ok=True)
    for name, note, frames, duration, options in CANDIDATES:
        write(f"{name}.wav", call(frames, duration, **options), directory=out)
        print(f"    {note}")
    print(f"\nListen: for f in {out}/*.wav; do echo $f; afplay $f; sleep 0.5; done")


def main():
    if "--candidates" in sys.argv:
        write_candidates()
        return

    OUT_DIR.mkdir(parents=True, exist_ok=True)

    # ── nya: short "nya!" (default) ────────────────────────────────────
    # Completion: one 250 ms call. Waiting: two 180 ms calls. Both lengths were chosen by ear.
    write("nya-done.wav", call(NYA, 0.25))
    write("nya-waiting.wav", calling(NYA, 0.18))

    # ── nyaan: drawn-out "nyaa" ──────────────────────────────────────
    # The same voice with only the duration stretched. It feels more like being beckoned, but is heavier as a notification.
    write("nyaan-done.wav", call(NYA, 0.45))
    write("nyaan-waiting.wav", calling(NYA, 0.25))

    # ── mew: kitten chirp ─────────────────────────────────────────────
    # Ends without closing the mouth, so the tail is light. Fewer overtones make the voice thinner.
    kitten = dict(harmonics=10)
    write("mew-done.wav", call(MEW, 0.20, **kitten))
    write("mew-waiting.wav", calling(MEW, 0.15, **kitten))


if __name__ == "__main__":
    main()
