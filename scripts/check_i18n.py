#!/usr/bin/env python3
"""Check the web app's translations.

1. en.json and vi.json have exactly the same keys, none empty.
2. Every t('key') used in web/*.js exists (template keys t(`a.${x}`) need some key with that prefix).
3. Every error code the server can return has an err.<code> entry.
4. No user-visible English sentence is hard-coded in web/*.js (mark intentional ones with `i18n-ok`).

Exit status 1 on any problem.
"""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
problems = []

en = json.loads((WEB / "i18n/en.json").read_text())
vi = json.loads((WEB / "i18n/vi.json").read_text())
for k in sorted(set(en) ^ set(vi)):
    problems.append(f"key only in {'en' if k in en else 'vi'}: {k}")
for name, d in (("en", en), ("vi", vi)):
    for k, v in d.items():
        if not v.strip():
            problems.append(f"empty {name} value: {k}")

js = {p.name: p.read_text() for p in WEB.glob("*.js")}
for fname, src in js.items():
    for m in re.finditer(r"\bt\(\s*'([^']+)'", src):
        if m.group(1) not in en:
            problems.append(f"{fname}: missing key {m.group(1)}")
    for m in re.finditer(r"\bt\(\s*`([^`$]*)\$\{", src):
        prefix = m.group(1)
        if not any(k.startswith(prefix) for k in en):
            problems.append(f"{fname}: no keys with prefix {prefix}")
    # keys reached through lookup tables such as STATE_TEXT = { x: 'st.x' }
    for m in re.finditer(r"'((?:st|err|nvr|cam|grid|user|test|status|stream|log)\.[\w.]+)'", src):
        if m.group(1) not in en:
            problems.append(f"{fname}: missing key {m.group(1)}")

api = (ROOT / "src/api.rs").read_text()
codes = set(re.findall(r'err\(\d+, "(\w+)"\)', api))
codes |= set(re.findall(r'Err\("(\w+)"\.into\(\)\)', api))
codes |= set(re.findall(r'ok_or\("(\w+)"\)', api))
for c in sorted(codes):
    if f"err.{c}" not in en:
        problems.append(f"server error code without text: err.{c}")

statuses = set(re.findall(r'StreamStatus\("(\w+)"\)', api))
hub = (ROOT / "src/hub.rs").read_text()
statuses |= set(re.findall(r'(?:finish|shutdown|stop_where)\([^"]*"(\w+)"', hub + api))
app_js = js.get("app.js", "")
for s in sorted(statuses):
    if not re.search(rf"\b{s}:", app_js) and s not in ("stopped",):
        problems.append(f"stream status '{s}' not handled in app.js STATE_TEXT")

sentence = re.compile(r"(['\"])([A-Z][a-z]+(?: [A-Za-z,.'’]+){1,})\1")
for fname, src in js.items():
    for i, line in enumerate(src.splitlines(), 1):
        if "i18n-ok" in line or line.strip().startswith("//"):
            continue
        for m in sentence.finditer(line):
            problems.append(f"{fname}:{i}: hard-coded text {m.group(2)!r}")

if problems:
    print("\n".join(problems))
    sys.exit(1)
print(f"i18n OK: {len(en)} keys, {len(codes)} server error codes, {len(statuses)} stream statuses")
