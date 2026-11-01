"""Extract the complete X32 parameter schema from X32-Edit into data/schema/x32.json.

Method (see docs/research/x32-edit-schema.md): X32-Edit 4.4.1 embeds the console's parameter model.
We emulate `Croot::Croot()` (Unicorn, every import stubbed) and read the resulting Cnode/Cparam
objects; per-FX-type parameter sets come from running `Cfxunit::update()` for every /fx/N/type.
Every float/int definition is enumerated through the app's own `Cparam::getString()` and compared
with the pure-Python model in x32fmt.py (results in "validation.format"). The app's own parser and
serialiser are then used to round-trip fixtures/Rivers.scn ("validation.app_roundtrip").

Reproduce:
    python3 -m venv VENV && VENV/bin/pip install unicorn capstone lief
    VENV/bin/python -I tools/schema-extract/extract.py \\
        --app fixtures/extracted/X32-Edit.app --scn fixtures/Rivers.scn --out data/schema/x32.json
"""
import argparse
import hashlib
import json
import os
import re
import struct
import sys
from collections import OrderedDict, defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import x32fmt  # noqa: E402
import x32tree  # noqa: E402

CFXPAR_VPTR = 0x10101D7E8          # vtable for Cfxpar + 0x10
FXALG_SEQUENCE = 0x10101D268       # char *fxalg_sequence[8]: /fx/N/type index -> algorithm id
FXDEFS = 0x10101CAC8               # Cfxdsp::fxdefs[61] {char *name; u64 flags; int npar; cfg *}
EFFECT_NAME = 0x101030B28          # char *_effect_name[61] (long names, algorithm order)
FXCFG_SIZE = 40                    # {f32 min,max; int steps(<0: log); char *fmt; int unit; f32 def; char *name}


# ----------------------------------------------------------------------------- fields
def field_from_raw(r, tree=None, p=None):
    """Turn raw Cparam fields into a schema field (documented in x32-edit-schema.md §2)."""
    k = r["kind"]
    f = OrderedDict(name=r["name"])
    if k == "enum":
        f.update(type="enum", values=r["enum"], osc="i")
        f["scn"] = "enum token"
    elif k == "string":
        f.update(type="string", maxlen=r["imax"], osc="s")
        f["scn"] = 'double-quoted, "" when empty'
    elif k == "int":
        m = re.fullmatch(r"%%%0(\d+)b", r["fmt"] or "")
        if m:
            f.update(type="bitset", bits=int(m.group(1)), range=[r["imin"], r["imax"]], osc="i")
            f["scn"] = "%" + "b" * int(m.group(1)) + " (MSB first, bit 0 = item 1 = rightmost)"
        else:
            f.update(type="int", range=[r["imin"], r["imax"]], osc="i", fmt=r["fmt"])
            f["scn"] = "decimal"
        if r["unit"]:
            f["unit"] = r["unit"]
    else:
        n = r["imax"]
        f.update(type="float", steps=n + 1, osc="f")
        d = dict(kind=k, f0=r["f0"], f1=r["f1"], imax=n, fmt=r["fmt"])
        if k == "linf":
            f.update(taper="lin", min=r["f0"], max=r["f1"])
        elif k == "logf":
            lo = r["f0"]
            hi = x32fmt.value(d, n)
            f.update(taper="log", min=lo, max=hi, log_k=r["f1"])
        else:
            f.update(taper=k, min="-oo", max=x32fmt.value(d, n))
        if r["unit"]:
            f["unit"] = r["unit"]
        f["fmt"] = "%+5.1f (0.0 and -oo special)" if k in ("fader", "level") else r["fmt"]
        if n > 0:
            f["examples"] = {str(i): x32fmt.text(d, i) for i in sorted({0, n // 4, n // 2, n})}
        f["scn"] = "myspf " + f["fmt"]
    return f


def field_sig(f):
    return json.dumps(f, sort_keys=True)


# -------------------------------------------------------------------------- templating
def compress(vals):
    """['01','02','03','05'] -> '01-03,05'."""
    vals = sorted(vals, key=lambda v: int(v))
    out = []
    i = 0
    while i < len(vals):
        j = i
        while j + 1 < len(vals) and int(vals[j + 1]) == int(vals[j]) + 1 and len(vals[j + 1]) == len(vals[i]):
            j += 1
        out.append(vals[i] if i == j else f"{vals[i]}-{vals[j]}")
        i = j + 1
    return ",".join(out)


def is_index(c):
    return c.isdigit()


def template(nodes):
    """nodes: list of (path, fields). Collapse indexed siblings with identical fields."""
    groups = OrderedDict()
    for path, fields in nodes:
        comps = path.strip("/").split("/")
        gen = tuple("#" if is_index(c) else c for c in comps)
        idx = tuple(c for c in comps if is_index(c))
        groups.setdefault(gen, []).append((idx, fields))
    out = []
    for gen, members in groups.items():
        bysig = OrderedDict()
        for idx, fields in members:
            bysig.setdefault(json.dumps(fields, sort_keys=True), []).append(idx)
        for sig, idxs in bysig.items():
            fields = json.loads(sig, object_pairs_hook=OrderedDict)
            for block in split_product(idxs):
                out.append(make_pattern(gen, block, fields))
    return out


def split_product(idxs):
    """Split a set of index tuples into blocks that are cartesian products."""
    if not idxs or len(idxs[0]) == 0:
        return [idxs]
    sets = [sorted({t[k] for t in idxs}) for k in range(len(idxs[0]))]
    total = 1
    for s in sets:
        total *= len(s)
    if total == len(set(idxs)):
        return [idxs]
    first = OrderedDict()
    for t in idxs:
        first.setdefault(t[0], []).append(t)
    # merge first-position values whose remaining tuples are the same set
    byrest = OrderedDict()
    for v, ts in first.items():
        byrest.setdefault(tuple(sorted(t[1:] for t in ts)), []).append(v)
    blocks = []
    for rest, vs in byrest.items():
        sub = [(v,) + r for v in vs for r in rest]
        if len(byrest) == 1 and len(vs) == len(first):
            # rest sets differ in shape within one first value: recurse on the rest
            for v in vs:
                for b in split_product([r for r in rest]):
                    blocks.append([(v,) + r for r in b])
        else:
            blocks.extend(split_product(sub) if len(sub) < len(idxs) else [sub])
    return blocks


def make_pattern(gen, block, fields):
    sets = [sorted({t[k] for t in block}, key=int) for k in range(len(block[0]))] if block[0] else []
    comps = []
    k = 0
    for c in gen:
        if c == "#":
            s = sets[k]
            comps.append(s[0] if len(s) == 1 else f"[{compress(s)}]")
            k += 1
        else:
            comps.append(c)
    pat = "/" + "/".join(comps)
    return OrderedDict(pattern=pat, count=len(block), indices=sets, fields=fields)


# ------------------------------------------------------------------------------- FX
def fx_catalogue(t):
    e = t.e
    slots = OrderedDict()
    types = OrderedDict()
    long_names = []
    for a in range(61):
        long_names.append(e.cstr(e.u64(EFFECT_NAME + 8 * a)))
    for slot in range(1, 9):
        fx = t.find(f"/fx/{slot}")
        tp = e.u64(fx + 0x50)
        names = t.raw(tp)["enum"]
        slots[str(slot)] = names
        seq = e.u64(FXALG_SEQUENCE + 8 * (slot - 1))
        for ti, tname in enumerate(names):
            alg = e.u8(seq + ti)
            ent = FXDEFS + 32 * alg
            npar = e.i32(ent + 0x10)
            cfg = e.u64(ent + 0x18)
            t.fx_set_type(fx, ti)
            pars = t.fx_params(fx)
            plist = []
            for j in range(npar):
                r = t.raw(pars[j])
                f = field_from_raw(r)
                f["name"] = e.cstr(e.u64(cfg + FXCFG_SIZE * j + 0x20))
                f["par"] = f"{j + 1:02d}"
                f["default"] = t.text(pars[j])
                plist.append(f)
            entry = types.get(tname)
            if entry is None:
                types[tname] = OrderedDict(
                    token=tname, name=long_names[alg], algorithm=alg,
                    dsp_token=e.cstr(e.u64(ent)), npar=npar,
                    type_index={str(slot): ti}, params=plist)
            else:
                entry["type_index"][str(slot)] = ti
                if json.dumps(entry["params"]) != json.dumps(plist):
                    entry.setdefault("slot_differences", []).append(slot)
        t.fx_set_type(fx, 0)
    groups = OrderedDict()
    for s, names in slots.items():
        groups.setdefault(json.dumps(names), []).append(s)
    slot_lists = OrderedDict((",".join(v), json.loads(k)) for k, v in groups.items())
    return slot_lists, types


# ------------------------------------------------------------------------- validation
def verify_formats(t, params):
    """Compare x32fmt.text() with the app's getString() for every step of every distinct def."""
    seen = {}
    ok = bad = 0
    examples = []
    for p in params:
        r = t.raw(p)
        if r["kind"] in ("enum", "string") or r["imax"] <= r["imin"]:
            continue
        if r["kind"] == "int" and r["fmt"] == "%d" and r["imax"] - r["imin"] > 4096:
            rng = [r["imin"], r["imin"] + 1, r["imax"]]
        else:
            rng = range(r["imin"], r["imax"] + 1)
        key = json.dumps({k: v for k, v in r.items() if k not in ("name", "cur")}, sort_keys=True)
        if key in seen:
            continue
        seen[key] = 1
        d = dict(kind=r["kind"], f0=r["f0"], f1=r["f1"], imax=r["imax"], imin=r["imin"], fmt=r["fmt"])
        for i in rng:
            app = t.text(p, i)
            if x32fmt.text(d, i) == app:
                ok += 1
            else:
                bad += 1
                if len(examples) < 20:
                    examples.append([t.path(p), i, app, x32fmt.text(d, i)])
    return OrderedDict(definitions=len(seen), steps_checked=ok + bad, mismatches=bad,
                       mismatch_examples=examples)


def app_roundtrip(app_path, scn_path):
    """Parse Rivers.scn with the app's Cnode::processLine, re-serialise with getAllParams."""
    t = x32tree.Tree(app_path)
    t.mute_notifications()
    lines = open(scn_path, encoding="latin-1").read().splitlines()
    rejected = []
    for ln in lines[1:]:
        if t.parse_line(ln) != 1:
            rejected.append(ln)
    out = t.scn_text().splitlines()
    body = [ln for ln in lines[1:] if not ln.startswith("/-")]
    same = sum(1 for a, b in zip(body, out) if a == b)
    return OrderedDict(lines=len(lines), rejected_by_parser=rejected, body_lines_compared=len(body),
                       identical=same, serialised_lines=len(out),
                       note="getAllParams skips '-' nodes; the scene saver appends /-stat lines itself")


# ------------------------------------------------------------------------------- main
def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True, help="X32-Edit.app (or the Mach-O inside it)")
    ap.add_argument("--scn", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--default-scn", help="also write the serialised power-on tree here")
    a = ap.parse_args()
    exe = a.app
    if os.path.isdir(exe):
        exe = os.path.join(exe, "Contents", "MacOS", "X32-Edit")
    sha = hashlib.sha256(open(exe, "rb").read()).hexdigest()

    t = x32tree.Tree(exe)
    nodes = []          # (path, fields) for every node that owns params
    allparams = []
    seen_paths = set()
    dup_paths = []

    def walk(n):
        fields = []
        for k in t.kids(n):
            if t.is_param(k):
                if t.e.u64(k) == CFXPAR_VPTR:
                    fields.append(OrderedDict(name=t.name(k), type="fxpar",
                                              note="definition depends on /fx/N/type, see fx.types"))
                    continue
                allparams.append(k)
                fields.append(field_from_raw(t.raw(k)))
        if fields and n != t.root:
            p = t.path(n)
            if p in seen_paths:
                dup_paths.append(p)
            else:
                seen_paths.add(p)
                nodes.append((p, fields))
        for k in t.kids(n):
            if not t.is_param(k):
                walk(k)

    walk(t.root)
    default_scn = t.scn_text()
    if a.default_scn:
        open(a.default_scn, "w").write(default_scn)
    patterns = template(nodes)
    for pt in patterns:
        top = pt["pattern"].split("/")[1]
        pt["in_scene"] = not top.startswith("-")
    fmtcheck = verify_formats(t, allparams)
    slot_lists, fxtypes = fx_catalogue(t)
    rt = app_roundtrip(exe, a.scn)

    schema = OrderedDict()
    schema["format"] = "x32-schema/1"
    schema["doc"] = "docs/research/x32-edit-schema.md"
    schema["source"] = OrderedDict(app="X32-Edit", version="4.4.1", sha256=sha, slice="arm64",
                                   extractor="tools/schema-extract/extract.py")
    schema["kinds"] = OrderedDict(
        enum="int index into values; OSC ,i index; .scn token",
        int="OSC ,i; .scn decimal",
        bitset="OSC ,i; .scn %bbbb (bits digits, MSB first)",
        string="OSC ,s; .scn double-quoted",
        float="int step 0..steps-1 internally; OSC ,f = step/(steps-1); .scn per fmt",
        fxpar="/fx/N/par/NN: definition from fx.types[/fx/N/type]")
    schema["tapers"] = OrderedDict(
        lin="v = min + (max-min)*i/(steps-1)  (float32)",
        log="v = min * exp(log_k*i)  (float32; log_k = ln(max/min)/(steps-1))",
        fader="1024 steps, f=i/1023: f>=0.5: 40f-30; f>=0.25: 80f-50; f>=0.0625: 160f-70; "
              "i>0: 480f-90; i=0: -oo (thresholds compare i with (n+1)/2,/4,/16; n=1023)",
        level="as fader with n=160 (161 steps)")
    schema["node_count"] = len(nodes)
    schema["param_count"] = len(allparams)
    schema["duplicate_nodes"] = OrderedDict(
        count=len(dup_paths),
        note="Croot has two '-show' children with identical subtrees; the second is skipped",
        first=sorted(set(dup_paths))[:3])
    schema["nodes"] = patterns
    schema["fx"] = OrderedDict(slot_type_lists=slot_lists, types=fxtypes)
    schema["validation"] = OrderedDict(format=fmtcheck, app_roundtrip=rt)
    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    with open(a.out, "w") as fh:
        json.dump(schema, fh, indent=1)
        fh.write("\n")
    print(f"nodes {len(nodes)} params {len(allparams)} patterns {len(patterns)} "
          f"fx types {len(fxtypes)}; format {fmtcheck['steps_checked']} steps, "
          f"{fmtcheck['mismatches']} mismatches; roundtrip {rt['identical']}/{rt['body_lines_compared']} "
          f"rejected {len(rt['rejected_by_parser'])}")


if __name__ == "__main__":
    main()
