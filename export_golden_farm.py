"""Ekspor data "kunci jawaban" kebun dari simulator Python untuk menguji port Rust.

Jalankan di folder yang berisi farm_env.py dan farm_data.py (dari repo HF / notebook):
    python export_golden_farm.py --out fixtures/golden_farm

Isi:
  spec.json     system prompt + 8 tools (harus sama dengan farm_spec.json)
  routes.json   rute guru dari SETIAP sel yang bisa dicapai ke SETIAP target (null = tak terjangkau)
  states.json   ratusan keadaan kebun + prompt, kebutuhan, jam, keputusan guru,
                dan hasil pemeriksaan untuk beberapa jawaban (benar, rute salah, aksi salah)
"""
import argparse
import json
import os
import random

from farm_env import ALL_TARGETS, FIXED_GOAL, REACHABLE, check_route, route, route_text
from farm_data import (SYSTEM_PROMPT, TOOLS, _idle_state, _random_state, build_route_suite,
                       state_for_target, state_prompt, teacher_answer)


def snapshot(f):
    return {"T": f.T,
            "crops": [{k: c[k] for k in ("x", "y", "bed", "type", "stage", "wet", "since", "grow_at")} for c in f.crops],
            "feeders": [{k: d[k] for k in ("name", "k", "x", "y", "full", "empty_at", "since")} for d in f.feeders],
            "robot": {k: f.robot[k] for k in ("x", "y", "tank", "feed", "bag")}}


def checks(f, rng):
    """Beberapa jawaban kandidat dan hasil pemeriksaan yang diharapkan."""
    R = f.robot
    start = (R["x"], R["y"])
    _, tool, args, d = teacher_answer(f, random.Random(0))
    cands = [(tool, dict(args))]
    if args.get("route"):
        cands.append((tool, {**args, "route": "up 1, " + args["route"]}))
        cands.append((tool, {**args, "route": args["route"] + ", left 1"}))
        cands.append((tool, {**args, "route": "kanan 3"}))
    for t in ("water", "sow", "harvest", "feed"):
        tx, ty = rng.choice(ALL_TARGETS[:35])
        cands.append((t, {"x": tx, "y": ty, "route": route_text(route(start, (tx, ty)) or [])}))
    cands += [("sleep", {"route": ""}), ("wait", {})]
    out = []
    for t, a in cands:
        if t in FIXED_GOAL:
            target = FIXED_GOAL[t]
        elif t == "wait":
            target = None
        else:
            target = (a["x"], a["y"])
        ok, why = f.action_ok(t, target)
        r_ok, r_why, n = check_route(start, target, a.get("route", "")) if target else (True, "ok", 0)
        out.append({"tool": t, "args": a, "action_ok": ok, "action_reason": why,
                    "route_ok": r_ok, "route_reason": r_why, "route_steps": n})
    return out


def case(f, rng, src):
    R = f.robot
    thought, tool, args, d = teacher_answer(f, random.Random(0))
    return {"src": src, "state": snapshot(f),
            "expect": {"prompt": state_prompt(f), "day": f.day_num(), "clock": f.clock(), "phase": f.phase(),
                       "bedtime": f.bedtime(),
                       "needs": [{k: n[k] for k in ("k", "x", "y", "u", "d", "label")} for n in f.needs()],
                       "teacher": {"tool": tool, "args": args, "why": d["why"],
                                   "target": list(d["target"]) if d["target"] else None}},
            "checks": checks(f, rng)}


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="fixtures/golden_farm")
    ap.add_argument("--random", type=int, default=200)
    ap.add_argument("--idle", type=int, default=30)
    ap.add_argument("--cover", type=int, default=120)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    rng = random.Random(31337)

    json.dump({"system_prompt": SYSTEM_PROMPT, "tools": TOOLS}, open(f"{a.out}/spec.json", "w"), ensure_ascii=False, indent=1)

    routes = {}
    for s in sorted(REACHABLE):
        for t in ALL_TARGETS:
            r = route(s, t)
            routes[f"{s[0]},{s[1]}>{t[0]},{t[1]}"] = None if r is None else route_text(r)
    json.dump(routes, open(f"{a.out}/routes.json", "w"), ensure_ascii=False, indent=0)

    cases = [case(_random_state(rng), rng, "random") for _ in range(a.random)]
    cases += [case(_idle_state(rng), rng, "idle") for _ in range(a.idle)]
    suite = build_route_suite(4242)
    cases += [case(f, rng, "cover") for f in rng.sample(suite, a.cover)]
    json.dump(cases, open(f"{a.out}/states.json", "w"), ensure_ascii=False, indent=0)
    print(f"spec.json, routes.json ({len(routes)} rute), states.json ({len(cases)} keadaan) ditulis ke {a.out}")
