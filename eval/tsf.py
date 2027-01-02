"""Summarize the complete rounds from tsf.ps1, checking text before timing."""

import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
from statistics import median


def samples(path):
    times = defaultdict(list)
    output = []
    tests = []
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        if line.startswith("test app::native::native_") and line.endswith(" ... ok"):
            tests.append(line.split()[1].split("::")[-1])
        elif line.startswith("setup_us "):
            times["dll"].append(int(line.split()[1]) * 1000)
        elif line.startswith("fresh_us "):
            times["startup"].append(int(line.split()[-1]) * 1000)
        elif line.startswith("daily\t"):
            _, lap, text, shown, ended, keys, space, selection, enter = line.split("\t")
            output.append((lap, text, shown, ended))
            if lap == "0":
                continue
            if text == "kouen":  # Private field. Only compare numbered selection here.
                times["select"].append(int(selection))
                continue
            strokes = json.loads(keys)
            if len(strokes) != len(text):
                raise ValueError(f"{path}: incomplete keystrokes for {text}")
            times["first"].append(strokes[0])
            times["continuous"].extend(strokes[1:])
            times["space"].append(int(space))
            times["confirm"].append(int(enter))
            times["sentence"].append(sum(strokes) + int(space) + int(enter))
        elif line.startswith("commit "):
            _, lap, text, delay, key, elapsed = line.split()
            if lap != "0":
                metric = {("0", "13"): "enter", ("200", "13"): "enter_200",
                          ("200", "32"): "space_200"}[delay, key]
                times[metric].append(int(elapsed))

    required = ["native_model"] + ["native_fresh"] * 6 + [
        "native_daily", "native_commit", "native_model"
    ]
    if tests != required or len(output) != 132 or any(
        len(times[name]) != count for name, count in [
            ("startup", 6), ("dll", 6), ("space", 110), ("select", 10),
            ("enter", 9), ("enter_200", 9), ("space_200", 9)
        ]
    ):
        raise ValueError(f"{path}: incomplete TSF run")
    return output, times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path)
    parser.add_argument("builds", nargs="+", help="Folder names passed to tsf.ps1")
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 1 or len(set(args.builds)) != len(args.builds):
        parser.error("Expected a positive round count and distinct builds")

    reference = None
    rows = []
    for build in args.builds:
        runs = []
        for n in range(args.rounds):
            path = args.logs / f"{n}-{build}.txt"
            output, times = samples(path)
            if reference is None:
                reference = output
            if output != reference:
                diff = next(b for a, b in zip(reference, output) if a != b)
                raise ValueError(f"{path}: different conversion at {diff!r}")
            runs.append(times)
        for name in runs[0]:
            values = sorted(t for run in runs for t in run[name])
            medians = [median(run[name]) for run in runs]
            p95 = values[math.ceil(0.95 * len(values)) - 1]
            stats = median(values), p95, max(values), min(medians), max(medians)
            rows.append((build, name, len(values), *(f"{t / 1e6:.4f}" for t in stats)))

    print("build\tmetric\tn\tmedian_ms\tp95_ms\tmax_ms\trun_median_min_ms\trun_median_max_ms")
    for row in rows:
        print(*row, sep="\t")


if __name__ == "__main__":
    main()
