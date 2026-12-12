# Kebun AI — Panduan API untuk Frontend

> Versi 1 · 12 Desember 2026
> Spesifikasi lengkap: [`farmai-requirement.md`](./farmai-requirement.md). API key, session, CORS, dan bentuk error sama dengan Maze: [`frontend-api.md`](./frontend-api.md) bagian 2 dan 6.

Backend memegang seluruh dunia kebun. Frontend hanya menggambar isi `snapshot`, lalu mengubahnya dengan event SSE. Tidak ada simulasi di browser, kecuali hiasan (ayam, sapi, ikan yang berjalan-jalan).

```
1. new EventSource(/api/farms/main/stream?api_key=…)
2. event "snapshot"  → gambar semuanya
3. event lainnya     → ubah bagian yang disebut
```

## 1. Endpoint

| Method | Path | Session | Fungsi |
|---|---|---|---|
| `GET` | `/api/farms` | hanya `per_session` | `{"mode": "shared", "farms": [{id, mode, status, time, viewers, created_at}]}` |
| `GET` | `/api/farms/{id}` | – | Snapshot terbaru |
| `GET` | `/api/farms/{id}/stream` | – | Event live (SSE) |
| `POST` | `/api/farms` | wajib | Hanya `per_session`: buat kebun → `201` + snapshot |
| `POST` | `/api/farms/{id}/stop` | wajib (pemilik) | Hanya `per_session` → `202` |
| `POST` | `/api/farms/{id}/reset` | pemilik, atau `X-Admin-Key` di mode `shared` | Kebun baru di id yang sama → `200` + snapshot. Semua penonton menerima event `snapshot` |

Di mode `shared` (default) hanya ada satu kebun, `id = "main"`, yang ditonton semua orang. Waktunya sama dengan waktu nyata: satu hari kebun = 4 menit.

Di mode `per_session`, setiap session punya paling banyak satu kebun. Kebun yang tidak ditonton 10 menit dihentikan.

## 2. Snapshot

```json
{
  "id": "main", "mode": "shared", "status": "running",
  "width": 24, "height": 15, "map": [[0, 0, …], …],
  "time": {"T": 123480, "day": 1, "clock": "14:50", "phase": "afternoon", "bedtime": false},
  "robot": {"x": 3, "y": 4, "mode": "think", "inside": false, "tank": 6, "feed": 3, "bag": 0},
  "crops": [{"x": 2, "y": 5, "bed": "corn", "type": "corn", "stage": 2, "wet": true}, …],
  "feeders": [{"name": "chickens", "x": 14, "y": 5, "full": true}, …],
  "needs": [{"label": "water wheat (5,8)", "score": 14.8}, …],
  "stats_today": {"water": 12, "sow": 3, "harvest": 7, "feed": 2, "refill_water": 2, "deposit": 1, "sleep": 0, "wait": 0},
  "decision": {"call": 31, "source": "model", "tool": "water", …},
  "seq": 1797048885240
}
```

| Field | Arti |
|---|---|
| `status` | `running` · `paused` (30 detik tanpa penonton; lanjut sendiri begitu stream dibuka) |
| `map[y][x]` | Medan tetap, kode sama dengan panel "Peta angka" di HTML kebun: `0` rumput, `1` jalan, `2` pagar, `3` air, `4` sumur, `5` gudang, `6` pintu gudang, `8` tempat pakan, `10` tanah, `12` pohon, `13` rumah, `14` pintu rumah, `15` lampu, `16` jerami/orang-orangan |
| `robot.mode` | `think` · `walk` · `act` · `sleep`. `inside: true` = robot di dalam rumah, jangan digambar |
| `crops[].type` | `corn` · `wheat` · `null` (tanah kosong). `bed` = jenis bedengnya |
| `crops[].stage` | `0`–`3` (`3` = siap panen) |
| `feeders[].name` | `chickens` · `cows` · `fish`. `full: false` = lapar |
| `decision` | Event `decision` terakhir, supaya penonton baru langsung tahu robot sedang apa. `null` sebelum keputusan pertama |

`map` tidak berisi keadaan tanaman atau pakan; ambil dari `crops` dan `feeders`.

## 3. Event SSE

Setiap event punya `id`, termasuk `snapshot`.

| Event | Data | Untuk frontend |
|---|---|---|
| `snapshot` | Bagian 2 | **Ganti seluruh keadaan**, kapan pun event ini datang |
| `clock` | `{T, day, clock, phase, bedtime}` | Setiap 1 detik |
| `thinking` | `{call}` | Gelembung berpikir |
| `decision` | `{call, source, thought, tool, target, route, route_corrected, latency_ms}` | Panel "sekarang" dan log |
| `step` | `{x, y, t_ms}` | Robot pindah satu sel |
| `act` | `{tool, target, dur_ms}` | Animasi kerja di sel `target` selama `dur_ms` |
| `crop` | `{x, y, type, stage, wet}` | Satu tanaman berubah |
| `feeder` | `{name, full}` | Ternak lapar atau kenyang |
| `robot` | `{tank, feed, bag, mode, inside}` | Isi atau mode robot berubah |
| `needs` | `[{label, score}]`, maks 5 | Setiap keputusan dan setiap 2 detik |
| `day_end` | `{farm_id, day, started_at, ended_at, tasks, decisions, by_source, route_corrected, format_fallback, latency_ms: {avg, p95}}` | Ringkasan hari yang baru selesai |
| `paused` / `resumed` | `{}` | Waktu kebun berhenti / jalan lagi |
| `end` | `{"reason": "stopped"}` | Hanya `per_session`, setelah `stop`. Panggil `es.close()` |

Detail:

- **Event datang tepat waktu**, tidak berombongan seperti di Maze. Gambar langsung saat diterima. Jarak antar `step` ±200 ms (170 ms dibulatkan ke tick 40 ms), jadi haluskan gerakan selama ±200 ms per sel.
- `t_ms` = waktu kebun (`T`) saat langkah itu terjadi.
- `target` = `{x, y}` sel yang dikerjakan; `null` untuk `wait`. `tool`: `water`, `sow`, `harvest`, `feed`, `refill_water`, `deposit`, `sleep`, `wait`.
- `route` = rute yang benar-benar dijalankan, misalnya `"left 5, up 3, right 4"`. Kosong kalau robot sudah di sebelah target.
- Robot bisa batal di tengah jalan saat hari gelap: `robot` kembali ke `think` tanpa `act`, lalu `decision` baru (`sleep`).

`decision.source`:

| Nilai | Arti |
|---|---|
| `model` | Keputusan model. `route_corrected: true` = tugasnya dari model, rutenya diperbaiki backend |
| `teacher_timeout` | Model terlambat, gagal, atau mati. Guru yang memutuskan |
| `teacher_invalid` | Jawaban model tidak bisa dijalankan. Guru yang memutuskan |
| `mock` | Backend memakai `FARM_LLM_MODE=mock`: semua dari guru |

`latency_ms` = lama model menjawab; `null` kalau tidak ada jawaban yang dipakai tepat waktu.

### 3.1 Contoh

```ts
const es = new EventSource(`${API}/api/farms/main/stream?api_key=${encodeURIComponent(KEY)}`);
const on = (name: string, fn: (d: any) => void) =>
  es.addEventListener(name, (e) => fn(JSON.parse((e as MessageEvent).data)));

on("snapshot", (s) => setFarm(s));                        // selalu ganti semuanya
on("clock", (time) => patch({ time }));
on("step", ({ x, y }) => moveRobot(x, y, 200));
on("robot", (r) => patchRobot(r));
on("crop", (c) => patchCrop(c));
on("feeder", (f) => patchFeeder(f));
on("needs", (needs) => patch({ needs }));
on("thinking", () => showThinking(true));
on("decision", (d) => { showThinking(false); patch({ decision: d }); log(d); });
on("act", (a) => playWork(a.tool, a.target, a.dur_ms));
on("end", () => es.close());
```

### 3.2 Putus dan sambung ulang

`EventSource` menyambung ulang sendiri dengan `Last-Event-ID`. Berbeda dengan Maze:

- Id masih dikenal (±2.000 event terakhir, beberapa menit) → hanya event yang terlewat, **tanpa** `snapshot`.
- Id sudah tidak ada, atau server sempat restart → `snapshot` baru, lalu event berikutnya.

Jadi aturannya cukup satu: setiap `snapshot` mengganti seluruh keadaan. Tidak perlu menghitung sendiri mana yang sudah dilihat.

## 4. Error khusus kebun

| HTTP | `code` | Kapan |
|---|---|---|
| 403 | `admin_only` | `reset` kebun bersama tanpa `X-Admin-Key` yang benar, atau `ADMIN_KEY` kosong di server |
| 403 | `not_owner` | `stop`/`reset` kebun milik session lain |
| 404 | `farm_not_found` | Kebun tidak ada |
| 409 | `invalid_state` | `POST /api/farms` atau `stop` di mode `shared`; session sudah punya kebun |
| 429 | `too_many_farms` | `FARM_MAX_INSTANCES` tercapai |
| 503 | `farm_disabled` | `FARM_ENABLED=false`. Sembunyikan bagian kebun |
| 503 | `farm_starting` | Beberapa detik pertama setelah server start. Coba lagi |

`GET /health` juga berisi `farm_llm` (`up` · `down` · `off`) dan `farm_llm_mode` (`http` · `mock`). `farm_llm: "down"` tidak membuat status `degraded`, karena kebun tetap berjalan dengan guru.
