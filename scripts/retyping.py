"""打ち直しの記録を、消した打鍵と打ち直した打鍵の組にして、多い順に並べる。

使い方: uv run scripts/retyping.py [記録.jsonl]
"""

import json
import os
import sys
from collections import Counter
from pathlib import Path

EXTRA_STROKES = 2  # 抜けや余りも見分けられるように、消した数より多めに見る


def corrections(strokes):
    """(消した打鍵, 続きの2打までを含む打ち直した打鍵, 最初のBackspaceまでのミリ秒)を、順に返す。"""
    at = 0
    while at < len(strokes):
        pause, erased = strokes[at]["after"], ""
        while at < len(strokes) and "erased" in strokes[at]:
            erased = strokes[at]["erased"] + erased
            at += 1
        if not erased:
            at += 1
            continue
        retyped = ""
        for stroke in strokes[at:at + len(erased) + EXTRA_STROKES]:
            if len(stroke["key"]) != 1:
                break
            retyped += stroke["key"]
        yield erased, retyped, pause


def main():
    default = Path(os.environ.get("LOCALAPPDATA", ""), "aun", "retyped.jsonl")
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else default
    records = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
    strokes = sum(len(record["strokes"]) + record["clean_strokes"] for record in records)
    found = [each for record in records for each in corrections(record["strokes"])]
    print(f"打鍵 {strokes}、打ち直し {len(found)}")
    pairs = Counter((erased, retyped) for erased, retyped, _ in found)
    for (erased, retyped), count in pairs.most_common():
        pauses = sorted(ms for *pair, ms in found if tuple(pair) == (erased, retyped))
        print(f"{count}\t{erased} → {retyped}\t{pauses[len(pauses) // 2]}ミリ秒後")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
