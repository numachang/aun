# /// script
# requires-python = ">=3.11"
# ///
"""ja-homophone-benchの同音異義語の問題で、aunが正しい語を選べた数を測る。

使い方: uv run eval/homophones.py [--model モデル]
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODEL = Path("data/zenz/zenz-v3.1-xsmall-Q5_K_M.gguf")
THREADS = 4  # aunがモデルの採点に使うスレッド数の上限

SETS = ["ijidokun", "wikipedia"]
URL = "https://raw.githubusercontent.com/mtgto/ja-homophone-bench/bbbfbda2dcf9071f33b67fb7650023d779f50b34/"
FILES = {
    "LICENSE.md": "daf8e333dff233e6c63fe80a951b9b306d52d9567da573fcbeec034df4a23006",
    "data/ijidokun.jsonl": "2166e04e82ef250848c7b0120f665fee6ff66115bd64782bfcc87d340fdf421f",
    "data/wikipedia.jsonl": "03052eed1dbb471901cbd5d6913c328002a14d573d169ed74cad37bc5d8f82f7",
}


class Failure(Exception):
    pass


@dataclass(frozen=True)
class Case:
    keys: str
    context: str
    expected: str
    word: str
    tags: tuple[str, ...]


def correct(case, actual):
    return actual.endswith(case.word)


def log(message):
    print(message, file=sys.stderr, flush=True)


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def fetch(url, target, expected):
    if target.is_file() and sha256(target) == expected:
        return target
    log(f"取得: {url}")
    target.parent.mkdir(parents=True, exist_ok=True)
    part = target.with_name(target.name + ".part")
    with urllib.request.urlopen(url, timeout=60) as response, open(part, "wb") as file:
        shutil.copyfileobj(response, file, 1 << 20)
    actual = sha256(part)
    if actual != expected:
        part.unlink()
        raise Failure(f"{url}のsha256が違う: {actual}")
    part.replace(target)
    return target


def kana_table():
    table = {}
    for row, consonant in [("あいうえお", ""), ("かきくけこ", "k"), ("がぎぐげご", "g"), ("さしすせそ", "s"),
                           ("ざじずぜぞ", "z"), ("たちつてと", "t"), ("だぢづでど", "d"), ("なにぬねの", "n"),
                           ("はひふへほ", "h"), ("ばびぶべぼ", "b"), ("ぱぴぷぺぽ", "p"), ("まみむめも", "m"),
                           ("らりるれろ", "r")]:
        for kana, vowel in zip(row, "aiueo"):
            table[kana] = consonant + vowel
    table.update({"し": "shi", "ち": "chi", "つ": "tsu", "ふ": "fu", "じ": "ji", "や": "ya", "ゆ": "yu",
                  "よ": "yo", "わ": "wa", "を": "wo", "ー": "-", "、": ",", "。": "."})
    for kana, consonant in [("き", "ky"), ("ぎ", "gy"), ("し", "sh"), ("じ", "j"), ("ち", "ch"), ("に", "ny"),
                            ("ひ", "hy"), ("び", "by"), ("ぴ", "py"), ("み", "my"), ("り", "ry")]:
        for small, vowel in zip("ゃゅょ", "auo"):
            table[kana + small] = consonant + vowel
    return table


KANA = kana_table()


def romaji(reading):
    """打鍵にする。打てない文字があればNone。"""
    reading = "".join(chr(ord(c) - 96) if "ァ" <= c <= "ヶ" else c for c in reading)
    keys, i, small_tsu = "", 0, False
    while i < len(reading):
        if reading[i] == "っ":
            small_tsu = True
            i += 1
            continue
        if reading[i] == "ん":
            next_keys = "nn"
            i += 1
        elif reading[i:i + 2] in KANA:
            next_keys = KANA[reading[i:i + 2]]
            i += 2
        elif reading[i] in KANA:
            next_keys = KANA[reading[i]]
            i += 1
        elif reading[i].isascii() and reading[i].isdigit():
            next_keys = reading[i]
            i += 1
        else:
            return None
        if small_tsu:
            if next_keys[0] in "aiueon-,.0123456789":
                return None
            next_keys = ("t" if next_keys.startswith("ch") else next_keys[0]) + next_keys
            small_tsu = False
        keys += next_keys
    return None if small_tsu else keys


def surface(tokens):
    return "".join(token["s"] + token.get("o", "") for token in tokens)


def bench_case(question):
    """1問を、最後の句読点や括弧より後を打つ文例にする。打てないか、選択肢が1つならNone。"""
    tokens = question["skk"]["left"]
    cut = max([i + 1 for i, token in enumerate(tokens) if token["s"] in "、。「」（）()"] + [0])
    reading = "".join(
        re.sub("[a-z]+$", "", token["y"]) + token.get("o", "") if "y" in token else token["s"]
        for token in tokens[cut:]
    )
    keys = romaji(reading + question["reading"])
    if not keys or len(question["choices"]) < 2:
        return None
    answer = question["answer"]
    return Case(keys, question["context"] + surface(tokens[:cut]), surface(tokens[cut:]) + answer,
                answer, (answer,))


def json_lines(path):
    with open(path, encoding="utf-8") as file:
        return [json.loads(line) for line in file]


def bench_cases(name, directory):
    for file, expected in FILES.items():
        fetch(URL + file, directory / file, expected)
    cases = map(bench_case, json_lines(directory / "data" / f"{name}.jsonl"))
    return [case for case in cases if case]


def write_lines(path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    with open(temporary, "w", encoding="utf-8", newline="\n") as file:
        for row in rows:
            file.write(json.dumps(row, ensure_ascii=False) + "\n")
    temporary.replace(path)


def read_answers(path, count):
    """答えの数が文例と合わないか、壊れていればNone。"""
    try:
        answers = [row["actual"] or "" for row in json_lines(path)]
    except (OSError, ValueError, KeyError, TypeError):
        return None
    return answers if len(answers) == count else None


def run_shards(rows, shards, command, temporary, cwd, environment=None):
    """rowsを分けて、command(入力, 出力)を並べて動かし、答えを元の順で返す。1つでも失敗したら残りを止める。"""
    shards = max(1, min(shards, len(rows)))
    children = []
    try:
        for i in range(shards):
            source, output, errors = (temporary / f"{i}.{kind}" for kind in ("in", "out", "log"))
            write_lines(source, rows[i::shards])
            with open(errors, "wb") as file:
                process = subprocess.Popen(command(source, output), cwd=cwd, env=environment,
                                           stdin=subprocess.DEVNULL, stdout=file, stderr=file)
            children.append((process, output, errors))
        while True:
            codes = [process.poll() for process, _, _ in children]
            for code, (_, _, errors) in zip(codes, children):
                if code not in (None, 0):
                    message = errors.read_text(encoding="utf-8", errors="replace")[-4000:]
                    raise Failure(f"変換に失敗した（終了コード{code}）:\n{message}")
            if None not in codes:
                break
            time.sleep(0.2)
    finally:
        for process, _, _ in children:
            if process.poll() is None:
                process.kill()
            process.wait()
    answers = [""] * len(rows)
    for i, (_, output, _) in enumerate(children):
        part = read_answers(output, len(rows[i::shards]))
        if part is None:
            raise Failure("答えを読めないか、数が文例と合わない")
        answers[i::shards] = part
    return answers


def build_aun(root):
    subprocess.run(["cargo", "build", "--release"], cwd=root, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    return root / target / "release" / ("aun.exe" if os.name == "nt" else "aun")


def resolve_model(model, root):
    model = model.resolve() if model else root / MODEL
    if not model.is_file():
        raise Failure(f"モデルがない: {model}")
    return model


def aun_answers(aun, cases, model, root):
    """モデルなしとありの答えを、表の行の名前ごとに返す。"""
    rows = [{"keys": c.keys, "context": c.context, "expected": c.expected, "tags": c.tags} for c in cases]
    name = re.sub(r"-Q[0-9].*", "", model.stem)
    answers = {}
    for row, options in [("aun（モデルなし）", []), (f"aun（{name}）", ["--model", str(model)])]:
        with tempfile.TemporaryDirectory() as temporary:
            answers[row] = run_shards(
                rows, (os.cpu_count() or 1) // THREADS,
                lambda source, output: [str(aun), "eval", "--summary", *options,
                                        "--answers", str(output), str(source)],
                Path(temporary), root)
    return answers


def print_table(columns, rows, cell):
    print("| | " + " | ".join(columns) + " |")
    print("| --- |" + " --- |" * len(columns))
    for row in rows:
        print(f"| {row} | " + " | ".join(cell(column, row) for column in columns) + " |")


def rate(hits):
    return f"{sum(hits)}/{len(hits)}（{sum(hits) / len(hits):.1%}）"


def save_results(path, cases, answers):
    """1文ごとの答え。answersは、列の名前から答えの一覧への対応。"""
    write_lines(path, [
        {"keys": case.keys, "context": case.context, "expected": case.expected,
         **{column: values[i] for column, values in answers.items()}}
        for i, case in enumerate(cases)
    ])


def measure():
    parser = argparse.ArgumentParser(description="同音異義語の問題で、aunの正解数を測る")
    parser.add_argument("--model", type=Path, help=f"省略時は{MODEL}")
    args = parser.parse_args()
    model = resolve_model(args.model, ROOT)
    work = ROOT / "data" / "homophones"
    loaded = {name: bench_cases(name, work) for name in SETS}
    aun = build_aun(ROOT)
    results = {}
    for name, cases in loaded.items():
        log(f"{name}: aunで{len(cases)}文を変換する")
        results[name] = aun_answers(aun, cases, model, ROOT)
        save_results(work / "results" / f"{name}.jsonl", cases,
                     dict(zip(["aun", "aun_model"], results[name].values())))
    print_table(SETS, list(results[SETS[0]]), lambda name, row: rate(
        [correct(case, answer) for case, answer in zip(loaded[name], results[name][row])]))


def main(run):
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8")
    try:
        run()
    except (Failure, OSError, subprocess.CalledProcessError) as error:
        log(str(error))
        sys.exit(1)


if __name__ == "__main__":
    main(measure)
