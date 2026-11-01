"""Validate an X32 scene (.scn) against data/schema/x32.json and report coverage.

Pure Python 3 (stdlib only; uses x32fmt.py from this directory). Every line must be either
  * a node line:  <node path> <one token per field, in schema order>, or
  * a param line: <node path>/<field name> <one token>  (e.g. /-stat/selidx Ch19),
and every token must be exactly what X32-Edit would print for some step of that field
(enum spelling, %bitset width, quoted string length, and float text from the app's formatter).
/fx/N/par lines are checked against the parameter list of the type set by the preceding /fx/N line.

    python3 tools/schema-extract/validate_scn.py fixtures/Rivers.scn [--schema data/schema/x32.json] [--json]

Exit status 0 when every line validates.
"""
import argparse
import json
import os
import re
import sys
from collections import Counter, OrderedDict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import x32fmt  # noqa: E402

HEADER = re.compile(r'^#(\d+\.\d+)#\s+"([^"]*)"\s+"([^"]*)"\s+%([01]+)\s+(\d+)\s*$')


def tokenize(s):
    out = []
    i = 0
    while i < len(s):
        if s[i].isspace():
            i += 1
            continue
        if s[i] == '"':
            j = s.find('"', i + 1)
            if j < 0:
                raise ValueError("unterminated string")
            out.append(s[i:j + 1])
            i = j + 1
        else:
            j = i
            while j < len(s) and not s[j].isspace():
                j += 1
            out.append(s[i:j])
            i = j
    return out


def pattern_regex(pat):
    parts = []
    for c in pat.strip("/").split("/"):
        m = re.fullmatch(r"\[(.*)\]", c)
        if not m:
            parts.append(re.escape(c))
            continue
        alts = []
        for rng in m.group(1).split(","):
            if "-" in rng:
                a, b = rng.split("-")
                w = len(a)
                alts += [str(v).zfill(w) for v in range(int(a), int(b) + 1)]
            else:
                alts.append(rng)
        parts.append("(?:" + "|".join(alts) + ")")
    return re.compile("^/" + "/".join(parts) + "$")


class Validator:
    def __init__(self, schema):
        self.s = schema
        self.nodes = [(pattern_regex(n["pattern"]), n) for n in schema["nodes"]]
        self.exact = {}
        for rx, n in self.nodes:
            if "[" not in n["pattern"]:
                self.exact[n["pattern"]] = n
        self.tables = {}
        self.fxtype = {}
        self.fxtypes = schema["fx"]["types"]

    def find(self, path):
        n = self.exact.get(path)
        if n:
            return n
        for rx, n in self.nodes:
            if rx.match(path):
                return n
        return None

    def float_table(self, f):
        key = json.dumps(f, sort_keys=True)
        t = self.tables.get(key)
        if t is None:
            d = dict(kind={"lin": "linf", "log": "logf"}.get(f["taper"], f["taper"]),
                     imax=f["steps"] - 1, fmt=f["fmt"])
            if f["taper"] == "lin":
                d.update(f0=f["min"], f1=f["max"])
            elif f["taper"] == "log":
                d.update(f0=f["min"], f1=f["log_k"])
            t = {}
            for i in range(f["steps"]):
                t.setdefault(x32fmt.text(d, i).strip(), i)
            self.tables[key] = t
        return t

    def check_token(self, f, tok):
        ty = f["type"]
        if ty == "enum":
            return tok in f["values"] or f"not in enum {f['values'][:8]}..."
        if ty == "string":
            if not (len(tok) >= 2 and tok[0] == '"' and tok[-1] == '"'):
                return "string not quoted"
            return len(tok) - 2 <= f["maxlen"] or f"string longer than {f['maxlen']}"
        if ty == "bitset":
            if not re.fullmatch("%[01]{" + str(f["bits"]) + "}", tok):
                return f"expected %{'b' * f['bits']}"
            v = int(tok[1:], 2)
            return f["range"][0] <= v <= f["range"][1] or "bitset out of range"
        if ty == "int":
            if not re.fullmatch(r"-?\d+", tok):
                return "not an int"
            return f["range"][0] <= int(tok) <= f["range"][1] or f"out of range {f['range']}"
        if ty == "float":
            return tok in self.float_table(f) or "not a value X32-Edit prints for this field"
        return f"unknown field type {ty}"

    def validate(self, lines):
        rep = OrderedDict(lines=len(lines), ok=0, errors=[], patterns=Counter(), fields_checked=0,
                          header=None)
        for no, raw in enumerate(lines, 1):
            line = raw.rstrip("\r\n")
            if not line.strip():
                rep["ok"] += 1
                continue
            if line.startswith("#"):
                m = HEADER.match(line)
                if m:
                    rep["header"] = dict(version=m.group(1), name=m.group(2), note=m.group(3),
                                         safes=m.group(4), flag=int(m.group(5)))
                    rep["ok"] += 1
                else:
                    rep["errors"].append([no, line[:60], "bad header"])
                continue
            try:
                toks = tokenize(line)
            except ValueError as e:
                rep["errors"].append([no, line[:60], str(e)])
                continue
            path, vals = toks[0], toks[1:]
            errs = self.check_line(path, vals, rep)
            if errs:
                rep["errors"].append([no, line[:60], errs])
            else:
                rep["ok"] += 1
        return rep

    def check_line(self, path, vals, rep):
        n = self.find(path)
        fields = None
        if n is not None:
            fields = n["fields"]
            pat = n["pattern"]
        else:
            parent, _, leaf = path.rpartition("/")
            pn = self.find(parent)
            if pn is not None:
                fl = [f for f in pn["fields"] if f["name"] == leaf]
                if fl:
                    fields = fl
                    pat = pn["pattern"] + "/" + leaf
        if fields is None:
            return "unknown address"
        rep["patterns"][pat] += 1
        m = re.fullmatch(r"/fx/(\d)", path)
        if m and vals:
            self.fxtype[m.group(1)] = vals[0]
        if fields and fields[0]["type"] == "fxpar":
            slot = path.split("/")[2]
            tname = self.fxtype.get(slot)
            if tname not in self.fxtypes:
                return f"/fx/{slot}/par before a valid /fx/{slot} type line"
            fx = self.fxtypes[tname]
            if slot not in fx["type_index"]:
                return f"type {tname} not allowed in FX slot {slot}"
            if len(vals) != len(fields):
                return f"expected {len(fields)} values, got {len(vals)}"
            errs = []
            for k, tok in enumerate(vals):
                if k < len(fx["params"]):
                    r = self.check_token(fx["params"][k], tok)
                else:
                    r = tok == "0" or "unused FX parameter must be 0"
                rep["fields_checked"] += 1
                if r is not True:
                    errs.append(f"par {k + 1:02d} ({fx['params'][k]['name'] if k < len(fx['params']) else '-'})"
                                f"={tok!r}: {r}")
            return errs
        if len(vals) != len(fields):
            return f"expected {len(fields)} values ({[f['name'] for f in fields]}), got {len(vals)}"
        errs = []
        for f, tok in zip(fields, vals):
            rep["fields_checked"] += 1
            r = self.check_token(f, tok)
            if r is not True:
                errs.append(f"{f['name']}={tok!r}: {r}")
        return errs


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    ap = argparse.ArgumentParser()
    ap.add_argument("scn")
    ap.add_argument("--schema", default=os.path.join(here, "..", "..", "data", "schema", "x32.json"))
    ap.add_argument("--json", action="store_true", help="print the full report as JSON")
    a = ap.parse_args()
    schema = json.load(open(a.schema))
    lines = open(a.scn, encoding="latin-1").read().splitlines()
    v = Validator(schema)
    rep = v.validate(lines)
    scene_patterns = [n["pattern"] for n in schema["nodes"] if n.get("in_scene")]
    seen = set(rep["patterns"])
    missing = [p for p in scene_patterns if p not in seen]
    rep["coverage"] = OrderedDict(
        scene_node_patterns=len(scene_patterns),
        scene_node_patterns_seen=len(scene_patterns) - len(missing),
        not_in_file=missing,
        fx_types_in_file=sorted(set(v.fxtype.values())))
    if a.json:
        rep["patterns"] = dict(rep["patterns"])
        print(json.dumps(rep, indent=1))
    else:
        print(f"{a.scn}: {rep['ok']}/{rep['lines']} lines valid, {rep['fields_checked']} values checked, "
              f"{len(rep['errors'])} errors")
        if rep["header"]:
            print(f"header: {rep['header']}")
        c = rep["coverage"]
        print(f"scene node patterns present: {c['scene_node_patterns_seen']}/{c['scene_node_patterns']}"
              f" (absent: {', '.join(c['not_in_file']) or '-'})")
        print(f"FX types used: {', '.join(c['fx_types_in_file'])}")
        for e in rep["errors"][:50]:
            print("ERROR line", *e)
    sys.exit(1 if rep["errors"] else 0)


if __name__ == "__main__":
    main()
