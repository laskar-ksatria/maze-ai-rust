"""Golden fixture untuk modul Tukang Pos (backend Rust v3).
Sumber kebenaran: spam_data.py (repo HF laskar-ks/spam-gemma3-270m)."""
import json, math, os, re, sys
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.environ.get("SPAM_DATA_DIR", HERE))
import spam_data as D

rand = json.load(open(os.path.join(HERE, "random_messages_en.json")))["messages"]

# ---------- 1. clean_text + user content ----------
edge = [
    "  hello   world  ",
    "line1\r\nline2",
    "tab\t\there",
    "a\n\n\n\n\nb",
    "a \n b",
    "Selamat! Anda menang 🎁 klik bit.ly/x",
    "\u00a0padded with nbsp\u00a0",
    "emoji 😂😂😂 at the end 😂",
    "x" * 598 + "😂😂😂",
    ("Kode OTP 123456 " * 50).strip(),
    "multi\n\nparagraph\n\n\nmessage",
    "UPPER CASE MESSAGE!!!",
]
clean_cases = [{"input": t, "user_content": D.user_prompt(t), "chars": len(D.clean_text(t))}
               for t in edge + [m["text"] for m in rand[:30]]]

# ---------- 2. parse_answer ----------
raws = ["spam | phishing", "ham | none", "spam | scam", "spam | promo", "spam | gambling", "spam | loan",
        " Spam | Phishing ", "spam|loan", "spam", "spam | unknownthing", "spam | none", "ham | scam",
        "ham", "HAM | NONE<end_of_turn>", "hello", "", "spam | phishing\nextra text", "spamming | promo"]
parse_cases = []
for r in raws:
    lab, cat = D.parse_answer(r)
    parse_cases.append({"raw": r, "label": lab, "category": cat})

# ---------- 3. P(spam) dari logprobs ----------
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

def resp(top, content):
    return {"choices": [{"message": {"role": "assistant", "content": content},
                         "logprobs": {"content": [{"token": top[0]["token"] if top else "", "logprob": top[0]["logprob"] if top else 0,
                                                   "top_logprobs": top}]}}]}

lp = [
    ([{"token": "spam", "logprob": -0.05}, {"token": "ham", "logprob": -3.02}], "spam | phishing"),
    ([{"token": "ham", "logprob": -0.01}, {"token": "spam", "logprob": -4.6}], "ham | none"),
    ([{"token": "spam", "logprob": -0.69}, {"token": "ham", "logprob": -0.70}, {"token": "sp", "logprob": -6}], "spam | scam"),
    ([{"token": " spam", "logprob": -0.2}, {"token": "Ham", "logprob": -1.8}], "spam | promo"),
    ([{"token": "spam", "logprob": -0.001}, {"token": "sp", "logprob": -7.1}], "spam | loan"),
    ([{"token": "ham", "logprob": -0.002}, {"token": "h", "logprob": -8.0}], "ham | none"),
    ([{"token": "hello", "logprob": -0.1}, {"token": "hi", "logprob": -2.0}], "hello"),
]
logprob_cases = []
for top, content in lp:
    p = p_from_top(top)
    lab, cat = D.parse_answer(content)
    logprob_cases.append({"response": resp(top, content), "p_spam": None if p is None else round(p, 6),
                          "text_label": lab, "text_category": cat})

# ---------- 4. Klasifikasi mock (tanpa model) ----------
SPAM_WORDS = {"win", "won", "winner", "prize", "claim", "free", "click", "link", "urgent", "verify", "account",
              "password", "otp", "code", "bank", "transfer", "fee", "loan", "casino", "bonus", "cash", "suspended",
              "locked", "gift", "reward", "selected", "hadiah", "menang", "klik", "gratis", "kode", "rekening",
              "diblokir", "undian", "pulsa", "pinjaman", "slot", "gacor", "admin", "segera"}
CAT_RULES = [("phishing", {"otp", "code", "password", "login", "verify", "account", "kode", "akun", "diblokir", "suspended", "locked"}),
             ("gambling", {"casino", "slot", "bet", "jackpot", "spins", "judi", "gacor", "togel"}),
             ("loan", {"loan", "loans", "credit", "pinjaman", "pinjol", "cair"}),
             ("promo", {"sale", "promo", "diskon", "off", "followers", "subscribe", "discount"})]
DOMAIN = re.compile(r"(https?://|\b[\w-]+\.(com|net|org|info|site|top|xyz|ly|id|apk|link|live|online)\b)")

def mock_classify(text):
    t = D.clean_text(text).lower()
    words = set(re.findall(r"[a-z0-9]+", t))
    score = len(words & SPAM_WORDS) + (1 if DOMAIN.search(t) else 0)
    if score < 2:
        return {"label": "ham", "category": "none", "p_spam": round(min(0.45, 0.05 + 0.2 * score), 6)}
    cat = next((c for c, ws in CAT_RULES if words & ws), "scam")
    return {"label": "spam", "category": cat, "p_spam": round(min(0.95, 0.15 + 0.2 * score), 6)}

mock_inputs = [m["text"] for m in rand[::6]] + [t for t, _ in D.GAME_TEST[:14]]
mock_cases = [{"input": t, **mock_classify(t)} for t in mock_inputs]

out = {"version": 1, "source": "spam_data.py + export_golden_spam.py",
       "system_prompt": D.SYSTEM_PROMPT, "user_prefix": "Message:\n", "max_chars_model": D.MAX_CHARS,
       "categories": D.CATEGORIES, "category_id": D.CATEGORY_ID,
       "mock_rule": {"spam_words": sorted(SPAM_WORDS), "category_rules": [[c, sorted(ws)] for c, ws in CAT_RULES],
                     "domain_regex": DOMAIN.pattern},
       "clean_cases": clean_cases, "parse_cases": parse_cases, "logprob_cases": logprob_cases, "mock_cases": mock_cases}
json.dump(out, open(os.path.join(HERE, "golden_spam.json"), "w"), ensure_ascii=False, indent=1)
print(len(clean_cases), len(parse_cases), len(logprob_cases), len(mock_cases))
acc = sum(mock_classify(m["text"])["label"] == m["truth"] for m in rand) / len(rand)
print("mock accuracy on random set:", round(acc, 3))
for c in parse_cases: print(repr(c["raw"]), "->", c["label"], c["category"])
