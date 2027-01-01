#!/usr/bin/env python3
"""QA 시나리오 파일을 더하고 검사하고, 실행 결과를 모은다.

  scenarios.py add    FILE "사용자가 쓴 문장"
  scenarios.py check  FILE
  scenarios.py result FILE RUN ID 통과|실패 --where 기기|시뮬레이터|사람 [--note 글]
  scenarios.py result FILE RUN ID 못함 --note 이유
  scenarios.py report FILE RUN [--only ID,ID]

FILE은 보통 docs/qa/scenarios.md, RUN은 이번 실행의 증거 폴더다.
"""
import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

FIELDS = ["원문", "전제", "단계", "기대", "우선순위", "실행", "근거"]
PRIORITIES = ["Critical", "High", "Medium", "Low"]
PLACES = ["기기", "시뮬레이터", "사람"]
RESULTS = ["통과", "실패", "못함"]
HEADING = re.compile(r"^## ([UA]-\d{2,}) (.+)$")
INTRO = """# QA 시나리오

`U-`는 사용자가 쓴 것이다. 원문은 고치지 않는다. `A-`는 코드와 문서를 읽고 만든 것이다.
"""


def parse(text):
    """[{id, title, fields}] 순서대로. 단계처럼 여러 줄인 칸은 들여 쓴 줄을 이어 붙인다."""
    found, field = [], None
    for line in text.splitlines():
        if head := HEADING.match(line):
            found.append({"id": head[1], "title": head[2].strip(), "fields": {}})
            field = None
        elif line.startswith("#"):
            field = None
        elif found and (item := re.match(r"^- (\S+?): ?(.*)$", line)) and item[1] in FIELDS:
            field = item[1]
            found[-1]["fields"][field] = item[2].strip()
        elif found and field and line.startswith(" ") and line.strip():
            joined = found[-1]["fields"][field] + "\n" + line.strip()
            found[-1]["fields"][field] = joined.strip()
    return found


def load(path):
    return parse(path.read_text(encoding="utf-8")) if path.exists() else []


def committed(path):
    """마지막 커밋에 있던 내용. git이 아니거나 처음이면 빈 글."""
    folder = path.resolve().parent
    shown = subprocess.run(["git", "-C", str(folder), "show", f"HEAD:./{path.name}"], capture_output=True, text=True)
    return shown.stdout if shown.returncode == 0 else ""


def repository(path):
    top = subprocess.run(["git", "-C", str(path.resolve().parent), "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    return Path(top.stdout.strip()) if top.returncode == 0 else Path.cwd()


def problems(path):
    scenarios, out = load(path), []
    if not scenarios:
        return ["시나리오가 하나도 없다"]
    ids = [s["id"] for s in scenarios]
    out += [f"{i}: 번호가 겹친다" for i in sorted({i for i in ids if ids.count(i) > 1})]
    root = repository(path)
    for s in scenarios:
        f, mine = s["fields"], s["id"].startswith("U-")
        need = [n for n in FIELDS if n != "원문" or mine]
        missing = [n for n in need if f.get(n, "") in ("", "-")]
        if missing:
            out.append(f"{s['id']}: 빈 칸 {', '.join(missing)}")
        if f.get("우선순위") and f["우선순위"] not in PRIORITIES + ["-"]:
            out.append(f"{s['id']}: 우선순위는 {', '.join(PRIORITIES)} 중 하나")
        places = [p.strip() for p in f.get("실행", "").split(",") if p.strip() not in ("", "-")]
        if [p for p in places if p not in PLACES]:
            out.append(f"{s['id']}: 실행은 {', '.join(PLACES)} 중에서 쉼표로")
        # 지어낸 근거를 막는다: 파일이면 정말 있어야 한다.
        for source in re.findall(r"`([^`]+)`", f.get("근거", "")):
            name, _, line = source.partition(":")
            file = root / name.split("#")[0]
            if not file.is_file():
                out.append(f"{s['id']}: 근거 파일이 없다 {name}")
            elif line.isdigit() and int(line) > len(file.read_text(encoding="utf-8", errors="replace").splitlines()):
                out.append(f"{s['id']}: 근거 줄이 없다 {source}")
        if not mine and "`" not in f.get("근거", ""):
            out.append(f"{s['id']}: 근거에 `파일:줄`이나 `문서`를 적는다")
    now = {s["id"]: s["fields"].get("원문") for s in scenarios}
    for old in parse(committed(path)):
        if old["id"].startswith("U-") and now.get(old["id"]) != old["fields"].get("원문"):
            out.append(f"{old['id']}: 사용자가 쓴 시나리오가 사라졌거나 원문이 바뀌었다")
    return out


def add(path, sentence):
    sentence = " ".join(sentence.split())
    if not sentence:
        sys.exit("시나리오 문장이 비어 있다")
    for s in load(path):
        if s["fields"].get("원문") == sentence:
            sys.exit(f"이미 있다: {s['id']}")
    # 지운 번호를 다시 쓰면 예전 결과와 섞인다.
    used = [int(s["id"][2:]) for s in load(path) + parse(committed(path)) if s["id"].startswith("U-")]
    new = f"U-{max(used, default=0) + 1:02d}"
    title = sentence if len(sentence) <= 40 else sentence[:39] + "…"
    block = [f"## {new} {title}", f"- 원문: {sentence}"]
    block += [f"- {n}: {'사용자' if n == '근거' else '-'}" for n in FIELDS[1:]]
    path.parent.mkdir(parents=True, exist_ok=True)
    text = path.read_text(encoding="utf-8") if path.exists() else INTRO
    path.write_text(text.rstrip() + "\n\n" + "\n".join(block) + "\n", encoding="utf-8")
    print(f"{new} 추가: {path}")


def lines(path):
    if not path.exists():
        return []
    return [json.loads(l) for l in path.read_text(encoding="utf-8").splitlines() if l.strip()]


def result(path, run, name, verdict, where, note):
    if name not in [s["id"] for s in load(path)]:
        sys.exit(f"{name}은(는) {path}에 없다")
    if verdict != "통과" and not note:
        sys.exit("실패와 못함에는 --note로 이유를 적는다")
    if verdict == "못함":
        where = "-"
    elif not where:
        sys.exit("어디서 했는지 --where로 적는다")
    if verdict == "통과" and where == "기기":
        # 기기에서 실제로 한 기록이 없으면 통과라고 적지 못한다.
        done = [s for s in lines(run / "steps.jsonl") if s["scenario"] == name and not s["error"] and not s["did"].startswith("scenario ")]
        if not done:
            sys.exit(f"{name}을(를) 기기에서 한 기록이 없다. 'qaphone scenario {name}' 뒤에 실행한다")
    run.mkdir(parents=True, exist_ok=True)
    entry = {"id": name, "result": verdict, "where": where, "note": note or ""}
    with (run / "results.jsonl").open("a", encoding="utf-8") as out:
        out.write(json.dumps(entry, ensure_ascii=False) + "\n")
    print(f"{name} {verdict} ({where})")


def report(path, run, only):
    wanted = [s for s in load(path) if not only or s["id"] in only]
    if only and len(wanted) != len(only):
        sys.exit(f"없는 번호: {', '.join(sorted(only - {s['id'] for s in wanted}))}")
    # 같은 곳에서 다시 하면 나중 것이 맞다. 기기와 시뮬레이터 결과는 따로 남긴다.
    last = {(r["id"], r["where"]): r for r in lines(run / "results.jsonl")}
    # 못했다가 나중에 했으면 못했다는 줄은 뺀다.
    last = {k: r for k, r in last.items() if k[1] != "-" or not any((k[0], p) in last for p in PLACES)}
    print("| 번호 | 시나리오 | 우선순위 | 결과 | 어디서 | 메모 |\n|---|---|---|---|---|---|")
    left = []
    for s in wanted:
        rows = [last[k] for k in last if k[0] == s["id"]]
        if not rows:
            left.append(s["id"])
            rows = [{"result": "안 함", "where": "-", "note": ""}]
        for r in rows:
            cells = [s["id"], s["title"], s["fields"].get("우선순위", "-"), r["result"], r["where"], r["note"]]
            print("| " + " | ".join(c.replace("|", "/").replace("\n", " ") for c in cells) + " |")
    final = {s["id"]: [last[k]["result"] for k in last if k[0] == s["id"]] for s in wanted}
    count = {v: sum(v in r for r in final.values()) for v in RESULTS}
    print(f"\n시나리오 {len(wanted)}개: " + ", ".join(f"{k} {v}" for k, v in count.items()) + f", 안 함 {len(left)}")
    serious = [s["id"] for s in wanted if s["fields"].get("우선순위") in PRIORITIES[:2]]
    unproved = [i for i in serious if (i, "기기") not in last]
    if unproved:
        print(f"아이폰에서 아직 안 본 Critical과 High: {', '.join(unproved)}")
    if left:
        print(f"결과가 없는 것: {', '.join(left)}")
        sys.exit(1)


def main():
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = cli.add_subparsers(dest="command", required=True)
    for name in ["add", "check", "result", "report"]:
        sub.add_parser(name).add_argument("file", type=Path)
    sub.choices["add"].add_argument("sentence")
    for name in ["result", "report"]:
        sub.choices[name].add_argument("run", type=Path)
    sub.choices["result"].add_argument("id")
    sub.choices["result"].add_argument("verdict", choices=RESULTS)
    sub.choices["result"].add_argument("--where", choices=PLACES)
    sub.choices["result"].add_argument("--note")
    sub.choices["report"].add_argument("--only")
    a = cli.parse_args()
    if a.command == "add":
        add(a.file, a.sentence)
    elif a.command == "check":
        if found := problems(a.file):
            sys.exit("\n".join(found))
        mine = sum(s["id"].startswith("U-") for s in load(a.file))
        print(f"이상 없음: 사용자 {mine}개, 자동 {len(load(a.file)) - mine}개")
    elif a.command == "result":
        result(a.file, a.run, a.id, a.verdict, a.where, a.note)
    else:
        report(a.file, a.run, set(a.only.split(",")) if a.only else set())


if __name__ == "__main__":
    main()
