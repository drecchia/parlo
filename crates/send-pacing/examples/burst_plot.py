"""Charts and tables for `examples/burst.rs`, from the CSVs it writes.

    cargo run -p send-pacing --example burst -- <out-dir>
    python crates/send-pacing/examples/burst_plot.py <out-dir>

Needs matplotlib. Writes PNG and SVG charts, summary.md, audit.md and
zoom.md into <out-dir>. Every number comes from the CSVs: nothing here
models pacing or rest.
"""

import csv
import os
import sys

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402
from matplotlib.lines import Line2D  # noqa: E402
from matplotlib.patches import Patch  # noqa: E402

OUT = sys.argv[1]
TEXT_COLUMNS = ("scenario", "kind", "blocked_by", "suspended_by", "active_segments", "started_local",
                "prepared_local", "sent_local", "outgoing_text", "received_texts")
rows = list(csv.DictReader(open(os.path.join(OUT, "messages.csv"), encoding="utf-8")))
for r in rows:
    for k, v in r.items():
        if k not in TEXT_COLUMNS:
            r[k] = int(v)
    # Times since the start, never negative: "from-until;from-until".
    r["segments"] = [tuple(int(x) for x in s.split("-")) for s in r["active_segments"].split(";") if s]
admission = list(csv.DictReader(open(os.path.join(OUT, "admission.csv"), encoding="utf-8")))
rests = list(csv.DictReader(open(os.path.join(OUT, "rests.csv"), encoding="utf-8")))
for rest in rests:
    rest["from_ms"], rest["until_ms"] = int(rest["from_ms"]), int(rest["until_ms"])
BURSTS = (100, 500, 1000)
MAIN = "admission_1000"
DEFAULT = "default_500"
run = {(s, b): [r for r in rows if r["scenario"] == s and r["burst"] == b] for s in (MAIN, DEFAULT) for b in BURSTS}
refused = {(a["scenario"], int(a["burst"])): int(a["refused_queue_full"]) for a in admission}

COMP = [("read", "leitura (contexto recebido)", "#4c72b0"), ("think", "pensar", "#dd8452"),
        ("reflect", "reflexão (palavras > 15)", "#55a868"), ("typing", "digitação", "#c44e52"),
        ("correct", "correção (fixa + releitura)", "#8172b3"), ("media", "mídia (foto, vídeo, voz)", "#937860")]
REST = {"quiet_window": ("#bdbdbd", "janela silenciosa 22:00-08:00"), "sleep": ("#3f51b5", "sono"),
        "long_break": ("#ff9800", "pausa longa (refeição)"), "short_break": ("#ffd54f", "pausa curta")}
BLK = {"prepare": "#999999", "account_interval": "#1f77b4", "chat_interval": "#17becf", "no_history": "#e377c2",
       "quota_minute": "#ff7f0e", "quota_hour": "#d62728", "quota_day": "#9467bd",
       **{k: v[0] for k, v in REST.items()}}
COLOR = {100: "C0", 500: "C1", 1000: "C3"}
NOTE = ("Execução real de send-pacing (Config::default, descanso ligado) em relógio virtual, transporte simulado: "
        "não é envio real nem benchmark de rede. Seed 0x5eed.")
START = "segunda 2026-01-05 08:00 America/Sao_Paulo"
ADMISSION = "Admissão 1000 só nesta simulação; Parlo admite 500 por padrão (o resto recebe 429 queue_full)."


def save(fig, name):
    for ext in ("png", "svg"):
        fig.savefig(os.path.join(OUT, f"{name}.{ext}"), dpi=130, bbox_inches="tight", pad_inches=0.3)
    plt.close(fig)


def rest_bands(ax, x0, x1, scale, kinds=("quiet_window", "sleep", "long_break", "short_break"), label=True):
    """Draws the rest intervals between x0 and x1 (in `scale` ms units)."""
    seen = set()
    for rest in rests:
        kind = rest["kind"]
        if kind not in kinds:
            continue
        a, b = rest["from_ms"] / scale, rest["until_ms"] / scale
        if b <= x0 or a >= x1:
            continue
        color, text = REST[kind]
        style = dict(facecolor=color, lw=0, alpha=0.35 if kind == "quiet_window" else 0.45, zorder=0)
        if kind == "sleep":
            # Hatched, so the quiet window under it stays visible.
            style = dict(facecolor="none", edgecolor=color, hatch="///", lw=0, alpha=0.5, zorder=1)
        ax.axvspan(max(a, x0), min(b, x1), label=text if label and kind not in seen else None, **style)
        seen.add(kind)


def steps(rs, accepted, xmax):
    xs, sent, pending = [0.0], [0], [accepted]
    for i, r in enumerate(rs):
        x = r["sent_ms"] / 3.6e6
        xs += [x, x]
        sent += [i, i + 1]
        pending += [accepted - i, accepted - i - 1]
    xs.append(xmax)
    sent.append(sent[-1])
    pending.append(pending[-1])
    return xs, sent, pending


def message_row(ax, r, y, scale, label=False):
    """A message's preparation (worked stretches, rests between them), its
    wait after preparing, and its send."""
    segments = r["segments"]
    for a, b in segments:
        ax.barh(y, (b - a) / scale, left=a / scale, height=0.7, color="#333333", zorder=3)
    for (_, b), (a, _) in zip(segments, segments[1:]):
        ax.barh(y, (a - b) / scale, left=b / scale, height=0.7, color="white", edgecolor="#3f51b5",
                hatch="xx", lw=0.6, zorder=2)
    if r["wait_ms"] > 0:
        ax.barh(y, r["wait_ms"] / scale, left=r["prepared_ms"] / scale, height=0.7,
                color=BLK[r["blocked_by"]], alpha=0.8, zorder=2)
    ax.plot(r["sent_ms"] / scale, y, "k|", ms=10, zorder=4)


# 0. Absorption over time: pending and sent, all bursts, with the rest.
for name, xmax in (("0_absorcao", 106), ("0_absorcao_zoom_4h", 4)):
    fig, (a1, a2) = plt.subplots(2, 1, figsize=(13, 8.5), sharex=True, layout="constrained")
    series = [(MAIN, b, f"{b} aceitas" + (" (admissão 1000)" if b == 1000 else ""), "-") for b in BURSTS]
    series.append((DEFAULT, 1000, f"1000 com limite padrão 500: 500 aceitas, {refused[(DEFAULT, 1000)]} recusadas (429)", "--"))
    for s, b, label, ls in series:
        rs = run[(s, b)]
        xs, sent, pending = steps(rs, len(rs), xmax)
        color = "k" if s == DEFAULT else COLOR[b]
        a1.plot(xs, pending, color=color, ls=ls, lw=1.6, label=label)
        a2.plot(xs, sent, color=color, ls=ls, lw=1.6, label=label)
    for a in (a1, a2):
        rest_bands(a, 0, xmax, 3.6e6, label=a is a1)
        a.set_xlim(0, xmax)
        a.grid(alpha=.3)
    a1.set_ylabel("mensagens pendentes na fila")
    a2.set_ylabel("mensagens enviadas (acumulado)")
    a2.set_xlabel(f"horas desde {START} (burst inteiro enfileirado em t = 0)")
    # Below the panels, so it hides no curve.
    handles, labels = a1.get_legend_handles_labels()
    fig.legend(handles, labels, loc="outside lower center", ncol=4, fontsize=8)
    fig.suptitle(("Zoom nas primeiras 4 h. " if xmax == 4 else "")
                 + "Absorção: a fila aceita o burst de uma vez e despacha aos poucos, um por vez (FIFO, 1 conta); faixas = descanso\n"
                 + ADMISSION + "\n" + NOTE, fontsize=9)
    save(fig, name)

# 1. Components of each plan, per message.
fig, axes = plt.subplots(3, 1, figsize=(15, 11), layout="constrained")
for ax, b in zip(axes, BURSTS):
    rs = run[(MAIN, b)]
    x = [r["seq"] + 1 for r in rs]
    bottom = [0.0] * len(rs)
    for key, label, color in COMP:
        h = [r[key + "_ms"] / 1000 for r in rs]
        ax.bar(x, h, bottom=bottom, width=1.0, color=color, label=label, lw=0)
        bottom = [a + c for a, c in zip(bottom, h)]
    ax.scatter(x, [r["base_sum_ms"] / 1000 for r in rs], s=6 if b == 100 else 1.5, c="k", zorder=3,
               label="contrafactual: mesma soma sem perfil × variação")
    ax.set_xlim(0.5, b + 0.5)
    ax.set_ylim(0, 260)
    ax.set_ylabel("trabalho de preparação (s)")
    ax.set_title(f"burst de {b}: componentes do Plan por mensagem (ordem FIFO)", fontsize=10)
    ax.grid(axis="y", alpha=.3)
axes[0].legend(ncol=4, fontsize=8, loc="upper center")
axes[-1].set_xlabel("ordem da mensagem na fila")
fig.suptitle("Trabalho de preparação = soma das componentes, cada uma × perfil × variação (por mil), limitada a max_prepare_ms;\n"
             "o descanso não entra no trabalho: suspende-o (gráficos 2, 4 e 5). " + ADMISSION + "\n" + NOTE, fontsize=9)
save(fig, "1_componentes_por_mensagem")

# 2. Timeline of the first 40 messages.
rs = run[(MAIN, 100)][:40]
fig, ax = plt.subplots(figsize=(15, 11), layout="constrained")
xmax = max(r["sent_ms"] for r in rs) / 60000 + 40
rest_bands(ax, 0, xmax, 60000)
for r in rs:
    y = r["seq"] + 1
    message_row(ax, r, y, 60000)
    big = max(COMP, key=lambda c: r[c[0] + "_ms"])[0]
    held = f", suspensa {r['suspended_ms'] / 1000:.0f} s ({r['suspended_by']})" if r["suspended_ms"] else ""
    ax.text(r["sent_ms"] / 60000 + .4, y, f"{r['kind']}: trabalho {r['work_ms'] / 1000:.1f} s (maior: {big}){held}, "
            f"espera {r['wait_ms'] / 1000:.1f} s → {r['blocked_by']}", va="center", fontsize=7)
ax.invert_yaxis()
ax.set_xlim(0, xmax)
ax.set_xlabel(f"minutos desde {START} (burst inteiro na fila em t = 0)")
ax.set_ylabel("mensagem (ordem FIFO)")
ax.grid(axis="x", alpha=.3)
handles = [Patch(color="#333333", label="preparando (trabalho)"),
           Patch(facecolor="white", edgecolor="#3f51b5", hatch="xx", label="preparação suspensa pelo descanso")]
handles += [Patch(color=BLK[k], alpha=.8, label=f"espera: {k}") for k in
            sorted({r["blocked_by"] for r in rs if r["wait_ms"] > 0})]
handles += [Patch(color=REST[k][0], alpha=.45, label=REST[k][1]) for k in ("long_break", "short_break")]
handles += [Line2D([], [], color="k", marker="|", ls="", ms=9, label="despacho (Schedule.at)")]
ax.legend(handles=handles, loc="upper right", fontsize=8)
fig.suptitle("Primeiras 40 mensagens: cada uma só começa a preparar após o envio anterior; o descanso suspende a preparação "
             "e a espera extra é do limite em blocked_by\n" + NOTE, fontsize=9)
save(fig, "2_linha_do_tempo_primeiras_40")

# 3. Waits after the preparation and the limit that decided them.
fig, axes = plt.subplots(3, 1, figsize=(15, 10), layout="constrained")
for ax, b in zip(axes, BURSTS):
    rs = run[(MAIN, b)]
    for k, c in BLK.items():
        pts = [(r["seq"] + 1, max(r["wait_ms"], 1) / 1000) for r in rs if r["blocked_by"] == k]
        if pts:
            ax.scatter(*zip(*pts), s=10 if b == 100 else 4, color=c, label=f"{k} ({len(pts)})",
                       edgecolor="k" if k in REST else None, linewidth=0.3)
    ax.set_yscale("log")
    ax.set_ylim(5e-4, 2e5)
    ax.set_xlim(0.5, b + 0.5)
    ax.axhline(15, color="k", lw=.5, ls=":")
    ax.set_ylabel("espera após preparar (s, log)")
    ax.set_title(f"burst de {b}: último envio em {rs[-1]['sent_ms'] / 3.6e6:.1f} h", fontsize=10)
    ax.legend(ncol=5, fontsize=8, loc="upper left")
    ax.grid(alpha=.3)
axes[-1].set_xlabel("ordem da mensagem na fila (espera 0 desenhada em 1 ms; pontilhado: min_account_interval de 15 s)")
fig.suptitle("Espera entre o fim da preparação e o despacho, e o limite que a decidiu (3/min, 30/h, 200/dia móveis; "
             "descanso: janela silenciosa, sono, pausas)\n" + ADMISSION + " " + NOTE, fontsize=9)
save(fig, "3_espera_e_limitador")

# 4. Zoom: a preparation that a break interrupts, with its neighbours.
rs = run[(MAIN, 1000)]
cut = [r for r in rs if r["suspended_ms"] > 0
       and not any(k in r["suspended_by"] for k in ("quiet_window", "sleep"))]
zoom = cut[0] if cut else max(rs, key=lambda r: r["suspended_ms"])
around = [r for r in rs if zoom["seq"] - 2 <= r["seq"] <= zoom["seq"] + 2]
x0 = around[0]["started_ms"] / 60000 - 2
x1 = around[-1]["sent_ms"] / 60000 + 4
fig, ax = plt.subplots(figsize=(14, 5.5), layout="constrained")
rest_bands(ax, x0, x1, 60000)
for r in around:
    message_row(ax, r, r["seq"] + 1, 60000)
    ax.text(r["sent_ms"] / 60000 + .15, r["seq"] + 1,
            f"#{r['seq'] + 1} {r['kind']}: início {r['started_local'][11:19]}, pronto {r['prepared_local'][11:19]}, "
            f"envio {r['sent_local'][11:19]} ({r['blocked_by']})", va="center", fontsize=8)
ax.invert_yaxis()
ax.set_xlim(x0, x1)
ax.set_xlabel(f"minutos desde {START}")
ax.set_ylabel("mensagem (ordem FIFO)")
ax.grid(axis="x", alpha=.3)
ax.legend(handles=[Patch(color="#333333", label="preparando (trabalho)"),
                   Patch(facecolor="white", edgecolor="#3f51b5", hatch="xx", label="preparação suspensa"),
                   Patch(color=REST["short_break"][0], alpha=.45, label=REST["short_break"][1]),
                   Patch(color=REST["long_break"][0], alpha=.45, label=REST["long_break"][1]),
                   Line2D([], [], color="k", marker="|", ls="", ms=9, label="despacho")],
          loc="upper right", fontsize=8)
fig.suptitle(f"Zoom: a mensagem #{zoom['seq'] + 1} começa a preparar, para na pausa ({zoom['suspended_by']}, "
             f"{zoom['suspended_ms'] / 1000:.0f} s) e retoma só o trabalho que faltava\n" + NOTE, fontsize=9)
save(fig, "4_zoom_pausa_na_preparacao")

# 5. Several days and nights: every message of the 1000 burst.
rs = run[(MAIN, 1000)]
fig, ax = plt.subplots(figsize=(15, 9), layout="constrained")
xmax = rs[-1]["sent_ms"] / 3.6e6 + 4
rest_bands(ax, 0, xmax, 3.6e6)
for k, c in BLK.items():
    pts = [(r["sent_ms"] / 3.6e6, r["seq"] + 1) for r in rs if r["blocked_by"] == k]
    if pts:
        ax.scatter(*zip(*pts), s=5, color=c, edgecolor="k" if k in REST else None, linewidth=0.3,
                   label=f"envio segurado por {k} ({len(pts)})", zorder=3)
starts = [(r["started_ms"] / 3.6e6, r["seq"] + 1) for r in rs]
ax.plot(*zip(*starts), color="#555555", lw=0.5, label="início da preparação", zorder=2)
ax.set_xlim(0, xmax)
ax.set_ylim(0, len(rs) + 10)
ax.set_xlabel(f"horas desde {START}")
ax.set_ylabel("mensagem (ordem FIFO)")
ax.grid(alpha=.3)
ax.legend(loc="lower right", fontsize=8)
fig.suptitle("Burst de 1000 ao longo de vários dias e noites: nada é preparado nem enviado nas faixas de descanso.\n"
             "A cota diária (200 em 24 h móveis) esgota à tarde e segura a conta até a manhã seguinte; a noite (janela 22:00-08:00, "
             "com o sono hachurado quase todo dentro dela) coincide com essa espera e não é somada a ela\n"
             + ADMISSION + " " + NOTE, fontsize=9)
save(fig, "5_varios_dias_e_noites")


# Tables.
def hours(ms):
    return f"{ms / 3.6e6:.2f} h"


def clock(ms):
    return f"{ms // 3600000:02d}:{ms // 60000 % 60:02d}:{ms % 60000 / 1000:06.3f}"


with open(os.path.join(OUT, "summary.md"), "w", encoding="utf-8") as f:
    f.write("| cenário | burst | aceitas | recusadas (429) | 1º envio | 50% | 90% | 100% | preparações suspensas (total) | limite que decidiu (envios) |\n")
    f.write("|---|---|---|---|---|---|---|---|---|---|\n")
    for s in (MAIN, DEFAULT):
        for b in BURSTS:
            rs = run[(s, b)]
            n = len(rs)
            at = lambda p: rs[-(-p * n // 100) - 1]["sent_ms"]  # noqa: E731
            count = {}
            for r in rs:
                count[r["blocked_by"]] = count.get(r["blocked_by"], 0) + 1
            limits = ", ".join(f"{k} {v}" for k, v in sorted(count.items(), key=lambda kv: -kv[1]))
            held = [r for r in rs if r["suspended_ms"] > 0]
            f.write(f"| {s} | {b} | {n} | {refused[(s, b)]} | {rs[0]['sent_ms'] / 1000:.1f} s | {hours(at(50))} | "
                    f"{hours(at(90))} | {hours(at(100))} | {len(held)} ({sum(r['suspended_ms'] for r in held) / 60000:.1f} min) | {limits} |\n")
    f.write("\nIntervalos de descanso sorteados (rests.csv), por tipo:\n\n| tipo | quantos | duração mín | média | máx |\n|---|---|---|---|---|\n")
    for kind in REST:
        lengths = [(r["until_ms"] - r["from_ms"]) / 60000 for r in rests if r["kind"] == kind]
        f.write(f"| {kind} | {len(lengths)} | {min(lengths):.1f} min | {sum(lengths) / len(lengths):.1f} min | {max(lengths):.1f} min |\n")

with open(os.path.join(OUT, "audit.md"), "w", encoding="utf-8") as f:
    f.write(f"Burst de 1000, {MAIN}: as 6 primeiras mensagens, a primeira de cada limite e cada preparação suspensa. "
            f"Tempos desde {START}; durações em s.\n\n")
    f.write("| # | tipo | ctx msgs/palavras | var ‰ | jitter | read | think | reflect | typing | correct | media | trabalho | "
            "início | suspensa (por) | pronto | despacho | espera | blocked_by |\n")
    f.write("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n")
    rs = run[(MAIN, 1000)]
    picked = rs[:6] + [next(r for r in rs if r["blocked_by"] == k) for k in BLK if any(r["blocked_by"] == k for r in rs)]
    picked += [r for r in rs if r["suspended_ms"] > 0]
    seen = set()
    for r in sorted(picked, key=lambda r: r["seq"]):
        if r["seq"] in seen:
            continue
        seen.add(r["seq"])
        f.write(f"| {r['seq'] + 1} | {r['kind']}{' (chat novo)' if r['new_chat'] else ''} | {r['received_msgs']}/{r['read_words']} | "
                f"{r['variation_pm']} | {r['jitter_ms'] / 1000:.3f} | "
                + " | ".join(f"{r[c + '_ms'] / 1000:.3f}" for c, _, _ in COMP)
                + f" | {r['work_ms'] / 1000:.3f} | {clock(r['started_ms'])} | "
                f"{r['suspended_ms'] / 1000:.3f}{' (' + r['suspended_by'] + ')' if r['suspended_by'] else ''} | "
                f"{clock(r['prepared_ms'])} | {clock(r['sent_ms'])} | {r['wait_ms'] / 1000:.3f} | {r['blocked_by']} |\n")

with open(os.path.join(OUT, "zoom.md"), "w", encoding="utf-8") as f:
    f.write(f"Mensagens #{around[0]['seq'] + 1} a #{around[-1]['seq'] + 1} do burst de 1000 ({MAIN}), hora local de São Paulo.\n\n")
    f.write("| # | tipo | trabalho (s) | início | trechos de trabalho | suspensa (s, por) | pronto | despacho | blocked_by |\n")
    f.write("|---|---|---|---|---|---|---|---|---|\n")
    day = around[0]["started_local"][:11]
    base = around[0]["started_ms"] - int(around[0]["started_local"][11:13]) * 3600000 \
        - int(around[0]["started_local"][14:16]) * 60000 - round(float(around[0]["started_local"][17:]) * 1000)
    local = lambda ms: clock(ms - base)  # noqa: E731
    for r in around:
        pieces = ", ".join(f"{local(a)}-{local(b)}" for a, b in r["segments"])
        f.write(f"| {r['seq'] + 1} | {r['kind']} | {r['work_ms'] / 1000:.3f} | {r['started_local'][11:]} | {pieces} | "
                f"{r['suspended_ms'] / 1000:.3f} {r['suspended_by']} | {r['prepared_local'][11:]} | {r['sent_local'][11:]} | {r['blocked_by']} |\n")
    f.write(f"\nDescanso nesse trecho (rests.csv), dia {day.rstrip('T')}:\n\n")
    for rest in rests:
        if rest["until_ms"] >= around[0]["started_ms"] and rest["from_ms"] <= around[-1]["sent_ms"]:
            f.write(f"- {rest['kind']}: {rest['from_local'][11:]} a {rest['until_local'][11:]}\n")

for name in ("summary.md", "zoom.md"):
    print(open(os.path.join(OUT, name), encoding="utf-8").read())
