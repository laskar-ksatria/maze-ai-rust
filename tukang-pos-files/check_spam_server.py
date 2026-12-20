#!/usr/bin/env python3
"""Uji server model Tukang Pos (llama-server :4012). Hanya pustaka standar Python.

  python3 scripts/check_spam_server.py            # pakai env / default
  LLAMA_URL=http://127.0.0.1:4012 MODEL_DIR=/opt/spam-model/models python3 scripts/check_spam_server.py

Butuh di MODEL_DIR: spam_spec.json, sample_prompt.txt, spam_data.py (semuanya dari repo HF).
Keluar dengan kode 0 kalau semua lulus, 1 kalau ada yang gagal.
"""
import json, math, os, statistics, sys, time, urllib.request

URL = os.environ.get("LLAMA_URL", "http://127.0.0.1:4012").rstrip("/")
ALIAS = os.environ.get("LLAMA_ALIAS", "spam-gemma3-270m")
MODEL_DIR = os.environ.get("MODEL_DIR", "/opt/spam-model/models")
API_KEY = os.environ.get("LLAMA_API_KEY", "")
TEMPERATURE = float(os.environ.get("CHECK_TEMPERATURE", "0"))
MIN_GAME_ACC = float(os.environ.get("MIN_GAME_ACC", "0.9"))
MAX_P95_MS = float(os.environ.get("MAX_P95_MS", "1500"))

sys.path.insert(0, MODEL_DIR)
import spam_data as D  # noqa: E402

spec = json.load(open(os.path.join(MODEL_DIR, "spam_spec.json")))
THRESHOLD = float(spec.get("threshold", 0.5))


def post(path, body, timeout=30):
    req = urllib.request.Request(URL + path, data=json.dumps(body).encode(), method="POST",
                                 headers={"Content-Type": "application/json",
                                          **({"Authorization": "Bearer " + API_KEY} if API_KEY else {})})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read())


def p_from_top(top):
    ls = lh = None
    for e in top:
        t = e["token"].strip().lower()
        if t == "spam" and ls is None:
            ls = e["logprob"]
        elif t == "ham" and lh is None:
            lh = e["logprob"]
    if ls is None and lh is None:
        return None
    if lh is None:
        return 1.0
    if ls is None:
        return 0.0
    return 1.0 / (1.0 + math.exp(lh - ls))


def classify(text):
    t0 = time.time()
    r = post("/v1/chat/completions", {"model": ALIAS, "messages": D.messages_for(text), "temperature": TEMPERATURE,
                                      "max_tokens": 8, "logprobs": True, "top_logprobs": 10, "stream": False})
    ms = (time.time() - t0) * 1000
    ch = r["choices"][0]
    content = ch["message"].get("content") or ""
    try:
        p = p_from_top(ch["logprobs"]["content"][0]["top_logprobs"])
    except (KeyError, IndexError, TypeError):
        p = None
    return content, p, ms


def strip_bos(s):
    return s[len("<bos>"):] if s.startswith("<bos>") else s


ok = True

# 1. Format prompt sama dengan saat training
sample = open(os.path.join(MODEL_DIR, "sample_prompt.txt")).read()
mark = "<start_of_turn>model\n"
expected = strip_bos(sample[:sample.rindex(mark) + len(mark)])
sample_text = "Paket Anda tertahan, bayar ongkir di bit.ly/xx"   # teks contoh di notebook cell 11
got = strip_bos(post("/apply-template", {"messages": D.messages_for(sample_text)})["prompt"])
if got == expected:
    print("[OK]   format prompt sama dengan sample_prompt.txt")
else:
    ok = False
    i = next((k for k in range(min(len(got), len(expected))) if got[k] != expected[k]), min(len(got), len(expected)))
    print("[GAGAL] format prompt berbeda mulai karakter", i)
    print("  server  :", repr(got[max(0, i - 40):i + 40]))
    print("  training:", repr(expected[max(0, i - 40):i + 40]))

# 2. 28 pesan game
rows, lat = [], []
for text, truth in D.GAME_TEST:
    content, p, ms = classify(text)
    lab, cat = D.parse_answer(content)
    verdict = (("spam" if p >= THRESHOLD else "ham") if p is not None else lab)
    rows.append((text, truth, p, verdict, cat, content))
    lat.append(ms)
correct = sum(v == t for _, t, _, v, _, _ in rows)
print(f"\nPesan game (ambang {THRESHOLD}):")
for text, truth, p, verdict, cat, content in rows:
    mark_ = "✓" if verdict == truth else "✗"
    ps = "  -- " if p is None else f"{p:5.0%}"
    print(f"  {mark_} {ps} {str(verdict).upper():<4} {D.CATEGORY_ID.get(cat or '', '?'):<15} | {text[:60]}")
acc = correct / len(rows)
print(f"\nakurasi game {correct}/{len(rows)} = {acc:.1%} (minimal {MIN_GAME_ACC:.0%})")
if acc < MIN_GAME_ACC:
    ok = False
    print("[GAGAL] akurasi game di bawah batas")

ps = [p for _, _, p, _, _, _ in rows]
if any(p is None for p in ps):
    ok = False
    print("[GAGAL] logprobs tidak berisi token spam/ham untuk", sum(p is None for p in ps), "pesan")
elif all(p in (0.0, 1.0) for p in ps):
    ok = False
    print("[GAGAL] semua P(spam) persis 0 atau 1. Coba CHECK_TEMPERATURE=-1 (lalu POST_LLM_TEMPERATURE=-1 di backend)")
else:
    print("[OK]   P(spam) berisi angka di antara 0 dan 1")

p95 = statistics.quantiles(lat, n=20)[18] if len(lat) >= 20 else max(lat)
print(f"latensi: median {statistics.median(lat):.0f} ms, p95 {p95:.0f} ms (maks {MAX_P95_MS:.0f})")
if p95 > MAX_P95_MS:
    ok = False
    print("[GAGAL] latensi p95 terlalu tinggi")

print("\nLULUS" if ok else "\nGAGAL")
sys.exit(0 if ok else 1)
