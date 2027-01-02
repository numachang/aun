"""Windows x64 の TSF 試験で、毎回別ファイルの初回と再読込を比較する。"""

import argparse
import ctypes
import os
from pathlib import Path
import struct
import subprocess
import tempfile


def hard_faults(pid):
    # Windows x64 の SYSTEM_PROCESS_INFORMATION。子プロセスだけを集計する。
    data = ctypes.create_string_buffer(16 << 20)
    status = ctypes.windll.ntdll.NtQuerySystemInformation(5, data, len(data), None)
    if status:
        raise OSError(f"SystemProcessInformation: {status:#x}")
    pos = 0
    while True:
        step, count, process = struct.unpack_from("<I12xI60xQ", data, pos)
        if process == pid:
            return count
        if not step:
            raise ProcessLookupError(pid)
        pos += step


def measure(exe, folder):
    env = dict(os.environ, AUN_BLOOD_DIR=folder, AUN_FAULT_PROBE="1", LOCALAPPDATA=folder)
    with subprocess.Popen(
        [exe, "--ignored", "--nocapture", "native_fresh"],
        env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8",
    ) as child:
        faults = []
        load = total = None
        for line in child.stdout:
            if line.strip() == "probe":
                faults.append(hard_faults(child.pid))
                child.stdin.write("\n")
                child.stdin.flush()
            elif line.startswith("setup_us "):
                load = int(line.split()[1])
            elif line.startswith("fresh_us "):
                total = int(line.split()[-1])
        if child.wait() or len(faults) != 2 or load is None or total is None:
            raise RuntimeError(f"native_fresh failed: {folder}")
        return faults[1] - faults[0], load, total


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="release 版の tsf 試験プログラム")
    parser.add_argument("folders", nargs="+", type=Path, help="比較する版別フォルダー")
    parser.add_argument("--rounds", type=int, default=15)
    args = parser.parse_args()
    if os.name != "nt" or struct.calcsize("P") != 8:
        parser.error("Windows x64 の Python が必要です")
    print("round", "folder", "read", "hard_faults", "load_us", "first_us", sep="\t")
    for n in range(args.rounds):
        start = n % len(args.folders)
        for src in args.folders[start:] + args.folders[:start]:
            with tempfile.TemporaryDirectory(dir=args.exe.resolve().parent) as tmp:
                for name in ("aun_windows.dll", "aun.dict", "meanings.tsv", "vcruntime140.dll"):
                    path = src / name
                    if name == "vcruntime140.dll" and not path.exists():
                        continue
                    # COPY_FILE_NO_BUFFERING | COPY_FILE_FAIL_IF_EXISTS
                    if not ctypes.windll.kernel32.CopyFileExW(
                        str(path), str(Path(tmp) / name), None, None, None, 0x1001
                    ):
                        raise ctypes.WinError()
                for read in ("first", "repeat"):
                    result = measure(args.exe.resolve(), tmp)
                    print(n, src, read, *result, sep="\t", flush=True)


if __name__ == "__main__":
    main()
