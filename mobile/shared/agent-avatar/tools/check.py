"""Verify the mobile asset bundle without requiring a browser or Pillow."""
import json
import math
import re
import struct
from pathlib import Path

assets = Path(__file__).resolve().parents[1] / "assets"
data = json.loads((assets / "manifest.json").read_bytes())
states = set(data["states"])
assert states == set("idle thinking working waiting completed failed retrying queued collaborating paused offline".split())
assert len(set(data["colors"])) == 12
assert len(data["palette"]) == len(data["colors"])
assert all(re.fullmatch("#[0-9a-fA-F]{6}", color) for color in data["palette"])
for preset in data["featured"]:
    for key in ("shape", "material", "color"):
        assert preset[key] in data[key + "s"]
assert len(data["ink"]) == 12 * len(data["materials"])
assert all(re.fullmatch("#[0-9a-fA-F]{6}", color) for color in data["ink"])
files = {f"{shape}-{material}" for shape in data["shapes"] for material in data["materials"]}
files.update(data["characters"])
assert files == {path.stem for path in assets.glob("*.webp")}
for name in files:
    raw = (assets / f"{name}.webp").read_bytes()
    assert raw[:4] == b"RIFF" and raw[8:16] == b"WEBPVP8X", name
    assert struct.unpack("<I", raw[4:8])[0] + 8 == len(raw), name
    width, height = [int.from_bytes(raw[i:i+3], "little") + 1 for i in (24, 27)]
    assert width % 4 == 0 and width * 3 == height * 4, name
tracks = data["tracks"]
reactions = states - {"idle", "paused", "offline", "completed"}
durations = data["durations"]
assert set(durations) == set(data["gestures"])
assert all(0 < seconds <= 30 / 15 for seconds in durations.values())
assert set(tracks) == (
    states | {"face-" + f for f in data["faces"]}
    | {"gesture-" + g for g in durations} | {"reaction-" + s for s in reactions}
)
for name, frames in tracks.items():
    assert len(frames) == (126 if name in states else 1 if name.startswith("face-") else 30), name
    for row in frames:
        assert len(row) == 21 and all(map(math.isfinite, row)), name
        assert 0 <= row[5] < 12 and int(row[5]) == row[5] and 0 <= row[6] <= 1, name
    still = name.startswith("face-") or name in {"paused", "offline"}
    assert still == all(row == frames[0] for row in frames), name

# The loop needs a visible breath even on a small icon.
lift = [row[1] for row in tracks["idle"][-90:]]
assert min(lift) < -3 and max(lift) > 3


# At peak glance the thinking eyes center on the viewer. Editor glances look left.
def gaze_x(track):
    row = tracks[track][round(durations["glance"] * 15 / 2)]
    return (row[10] + row[17]) / 2


assert abs(gaze_x("reaction-thinking")) < 0.01
assert gaze_x("gesture-glance") < -10
assert any(row[6] > 0 for row in tracks["completed"])
assert not any(row[6] for row in tracks["completed"][-90:])
print(f"Validated {len(files)} atlases and {len(tracks)} tracks")
