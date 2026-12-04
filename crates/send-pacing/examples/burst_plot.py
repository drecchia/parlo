"""Charts and tables for `examples/burst.rs`, from the CSVs it writes.

    cargo run -p send-pacing --example burst -- <out-dir>
    python crates/send-pacing/examples/burst_plot.py <out-dir>

Needs matplotlib. Writes PNG and SVG charts, summary.md and audit.md into
<out-dir>. Every number comes from the CSVs: nothing here models pacing.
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
TEXT_COLUMNS = ("scenario", "kind", "blocked_by", "outgoing_text", "received_texts")
rows = list(csv.DictReader(open(os.path.join(OUT, "messages.csv"), encoding="utf-8")))
for r in rows:
    for k, v in r.items():
        if k not in TEXT_COLUMNS:
            r[k] = int(v)
admission = list(csv.DictReader(open(os.path.join(OUT, "admission.csv"), encoding="utf-8")))
BURSTS = (100, 500, 1000)
MAIN = "admission_1000"
DEFAULT = "default_500"
run = {(s, b): [r for r in rows if r["scenario"] == s and r["burst"] == b] for s in (MAIN, DEFAULT) for b in BURSTS}
refused = {(a["scenario"], int(a["burst"])): int(a["refused_queue_full"]) for a in admission}

COMP = [("read", "leitura (contexto recebido)", "#4c72b0"), ("think", "pensar", "#dd8452"),
        ("reflect", "reflexão (palavras > 15)", "#55a868"), ("typing", "digitação", "#c44e52"),
        ("correct", "correção (fixa + releitura)", "#8172b3"), ("media", "mídia (foto, vídeo, voz)", "#937860")]
BLK = {"prepare": "#999999", "account_interval": "#1f77b4", "chat_interval": "#17becf", "no_history": "#e377c2",
       "quota_minute": "#ff7f0e", "quota_hour": "#d62728", "quota_day": "#9467bd", "quiet_window": "#2ca02c"}
COLOR = {100: "C0", 500: "C1", 1000: "C3"}
NOTE = ("Execução real de send-pacing (Config::default) em relógio virtual, transporte simulado: "
        "não é envio real nem benchmark de rede. Seed 0x5eed.")
START = "segunda 2026-01-05 08:00 America/Sao_Paulo"


def save(fig, name):
    for ext in ("png", "svg"):
        fig.savefig(os.path.join(OUT, f"{name}.{ext}"), dpi=130, bbox_inches="tight", pad_inches=0.3)
    plt.close(fig)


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


def quiet(ax, xmax):
    k = 0
    while 14 + 24 * k < xmax:
        ax.axvspan(14 + 24 * k, min(24 + 24 * k, xmax), color="0.9", lw=0,
                   label="quiet window 22:00-08:00" if k == 0 else None)
        k += 1


# 0. Absorption over time: pending and sent, all bursts.
for name, xmax in (("0_absorcao", 106), ("0_absorcao_zoom_4h", 4)):
    fig, (a1, a2) = plt.subplots(2, 1, figsize=(13, 8.5), sharex=True, layout="constrained")
    series = [(MAIN, b, f"{b} aceitas (admissão {1000 if b == 1000 else 'padrão'})", "-") for b in BURSTS]
    series.append((DEFAULT, 1000, f"1000 com limite padrão 500: 500 aceitas, {refused[(DEFAULT, 1000)]} recusadas (429)", "--"))
    for s, b, label, ls in series:
        rs = run[(s, b)]
        xs, sent, pending = steps(rs, len(rs), xmax)
        color = "k" if s == DEFAULT else COLOR[b]
        a1.plot(xs, pending, color=color, ls=ls, lw=1.6, label=label)
        a2.plot(xs, sent, color=color, ls=ls, lw=1.6, label=label)
    for a in (a1, a2):
        quiet(a, xmax)
        a.set_xlim(0, xmax)
        a.grid(alpha=.3)
    a1.set_ylabel("mensagens pendentes na fila")
    a2.set_ylabel("mensagens enviadas (acumulado)")
    a2.set_xlabel(f"horas desde {START} (burst inteiro enfileirado em t = 0)")
    a1.legend(loc="upper right", fontsize=8)
    fig.suptitle(("Zoom nas primeiras 4 h. " if xmax == 4 else "")
                 + "Absorção: a fila aceita o burst de uma vez e despacha aos poucos, um por vez (FIFO, 1 conta)\n"
                 + "Admissão 1000 só nesta simulação; Parlo admite 500 por padrão. " + NOTE, fontsize=9)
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
    ax.set_ylabel("preparação (s)")
    ax.set_title(f"burst de {b}: componentes do Plan por mensagem (ordem FIFO)", fontsize=10)
    ax.grid(axis="y", alpha=.3)
axes[0].legend(ncol=4, fontsize=8, loc="upper center")
axes[-1].set_xlabel("ordem da mensagem na fila")
fig.suptitle("Preparação = soma das componentes, cada uma × perfil × variação (por mil), limitada a max_prepare_ms\n" + NOTE, fontsize=9)
save(fig, "1_componentes_por_mensagem")

# 2. Timeline of the first 40 messages.
rs = run[(MAIN, 100)][:40]
fig, ax = plt.subplots(figsize=(15, 11), layout="constrained")
for r in rs:
    y = r["seq"] + 1
    s, rd, se = r["started_ms"] / 60000, r["ready_ms"] / 60000, r["sent_ms"] / 60000
    ax.barh(y, rd - s, left=s, height=.7, color="#444444")
    if se > rd:
        ax.barh(y, se - rd, left=rd, height=.7, color=BLK[r["blocked_by"]], alpha=.75)
    ax.plot(se, y, "k|", ms=9)
    big = max(COMP, key=lambda c: r[c[0] + "_ms"])[0]
    ax.text(se + .4, y, f"{r['kind']}: prep {(r['ready_ms'] - r['started_ms']) / 1000:.1f} s (maior: {big}), "
            f"espera {r['wait_ms'] / 1000:.1f} s → {r['blocked_by']}", va="center", fontsize=7)
ax.invert_yaxis()
ax.set_xlim(0, max(r["sent_ms"] for r in rs) / 60000 + 32)
ax.set_xlabel(f"minutos desde {START} (burst inteiro na fila em t = 0)")
ax.set_ylabel("mensagem (ordem FIFO)")
ax.grid(axis="x", alpha=.3)
ax.legend(handles=[Patch(color="#444444", label="preparação (started_at → ready_at)")]
          + [Patch(color=BLK[k], alpha=.75, label=f"espera: {k}") for k in ("account_interval", "no_history", "quota_hour")]
          + [Line2D([], [], color="k", marker="|", ls="", ms=9, label="despacho (Schedule.at)")], loc="upper right", fontsize=8)
fig.suptitle("Primeiras 40 mensagens: cada uma só começa a preparar após o envio anterior; "
             "a espera extra é do limite em blocked_by (account_interval inclui o jitter)\n" + NOTE, fontsize=9)
save(fig, "2_linha_do_tempo_primeiras_40")

# 3. Waits after the preparation and the limit that decided them.
fig, axes = plt.subplots(3, 1, figsize=(15, 10), layout="constrained")
for ax, b in zip(axes, BURSTS):
    rs = run[(MAIN, b)]
    for k, c in BLK.items():
        pts = [(r["seq"] + 1, max(r["wait_ms"], 1) / 1000) for r in rs if r["blocked_by"] == k]
        if pts:
            ax.scatter(*zip(*pts), s=10 if b == 100 else 4, color=c, label=f"{k} ({len(pts)})")
    ax.set_yscale("log")
    ax.set_ylim(5e-4, 2e5)
    ax.set_xlim(0.5, b + 0.5)
    ax.axhline(15, color="k", lw=.5, ls=":")
    ax.set_ylabel("espera após preparar (s, log)")
    ax.set_title(f"burst de {b}: último envio em {rs[-1]['sent_ms'] / 3.6e6:.1f} h", fontsize=10)
    ax.legend(ncol=4, fontsize=8, loc="upper left")
    ax.grid(alpha=.3)
axes[-1].set_xlabel("ordem da mensagem na fila (espera 0 desenhada em 1 ms; pontilhado: min_account_interval de 15 s)")
fig.suptitle("Espera entre o fim da preparação e o despacho, e o limite que a decidiu "
             "(3/min, 30/h, 200/dia móveis; quiet window 22:00-08:00)\n" + NOTE, fontsize=9)
save(fig, "3_espera_e_limitador")


# Tables.
def hours(ms):
    return f"{ms / 3.6e6:.2f} h"


def clock(ms):
    return f"{ms // 3600000:02d}:{ms // 60000 % 60:02d}:{ms % 60000 / 1000:06.3f}"


with open(os.path.join(OUT, "summary.md"), "w", encoding="utf-8") as f:
    f.write("| cenário | burst | aceitas | recusadas (429) | 1º envio | 50% | 90% | 100% | pico pendente | limite que decidiu (envios) |\n")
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
            f.write(f"| {s} | {b} | {n} | {refused[(s, b)]} | {rs[0]['sent_ms'] / 1000:.1f} s | {hours(at(50))} | "
                    f"{hours(at(90))} | {hours(at(100))} | {n} | {limits} |\n")

with open(os.path.join(OUT, "audit.md"), "w", encoding="utf-8") as f:
    f.write(f"Burst de 1000, {MAIN}: as 8 primeiras mensagens e a primeira de cada limite. Tempos desde {START}; durações em s.\n\n")
    f.write("| # | tipo | ctx msgs/palavras | var ‰ | jitter | read | think | reflect | typing | correct | media | preparação | início | pronto | despacho | espera | blocked_by |\n")
    f.write("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n")
    rs = run[(MAIN, 1000)]
    picked = rs[:8] + [next(r for r in rs if r["blocked_by"] == k) for k in BLK if any(r["blocked_by"] == k for r in rs)]
    seen = set()
    for r in picked:
        if r["seq"] in seen:
            continue
        seen.add(r["seq"])
        f.write(f"| {r['seq'] + 1} | {r['kind']}{' (chat novo)' if r['new_chat'] else ''} | {r['received_msgs']}/{r['read_words']} | "
                f"{r['variation_pm']} | {r['jitter_ms'] / 1000:.3f} | "
                + " | ".join(f"{r[c + '_ms'] / 1000:.3f}" for c, _, _ in COMP)
                + f" | {(r['ready_ms'] - r['started_ms']) / 1000:.3f} | {clock(r['started_ms'])} | {clock(r['ready_ms'])} | "
                f"{clock(r['sent_ms'])} | {r['wait_ms'] / 1000:.3f} | {r['blocked_by']} |\n")
print(open(os.path.join(OUT, "summary.md"), encoding="utf-8").read())
print(open(os.path.join(OUT, "audit.md"), encoding="utf-8").read())
