"""Plain MDX baseline: readmdict, as most Python tooling uses it.

Runs the queries `odix-cli bench` wrote (queries.json) so both use the same sample.

    python readmdict_baseline.py <file.mdx> <queries.json> <result.json> [open_runs]

Open = readmdict's MDX() constructor (header and every key block) plus the
dictionary a tool builds to find keys. Lookups read and zlib-decompress the
record block each time (readmdict has no cache) and follow @@@LINK= once.
Prefix lookup scans the key list, as readmdict has no sorted index. Fuzzy and
full-text search are not attempted.
"""

import json
import statistics
import sys
import time
import types
import zlib

# readmdict's package __init__ exits when python-lzo is missing, although its
# reader only needs LZO for pre-2.0 files. A stub lets zlib files load.
sys.modules.setdefault("lzo", types.ModuleType("lzo"))
from readmdict import MDX  # noqa: E402


def pct(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, max(0, int(-(-len(v) * p // 1)) - 1))]


def summary(v):
    us = [x * 1e6 for x in v]
    return {"n": len(us), "median_us": statistics.median(us), "p99_us": pct(us, 0.99),
            "mean_us": sum(us) / len(us), "max_us": max(us)}


class Plain:
    def __init__(self, path):
        self.path = path
        self.mdx = MDX(path)
        m = self.mdx
        self.index = {}
        for i, (_, key) in enumerate(m._key_list):
            self.index.setdefault(key.decode("utf-8", "ignore").lower(), []).append(i)
        # Record block table, read once.
        f = open(path, "rb")
        f.seek(m._record_block_offset)
        num_blocks = m._read_number(f)
        m._read_number(f)  # entries
        m._read_number(f)  # info size
        m._read_number(f)  # blocks size
        self.blocks = []
        file_off = 0
        decomp_off = 0
        info = []
        for _ in range(num_blocks):
            c = m._read_number(f)
            d = m._read_number(f)
            info.append((c, d))
        base = f.tell()
        for c, d in info:
            self.blocks.append((base + file_off, c, decomp_off, d))
            file_off += c
            decomp_off += d
        self.block_starts = [b[2] for b in self.blocks]
        self.total = decomp_off
        self.f = f
        self.offsets = [k[0] for k in m._key_list]

    def record(self, i):
        import bisect
        start = self.offsets[i]
        j = i + 1
        while j < len(self.offsets) and self.offsets[j] <= start:
            j += 1
        end = self.offsets[j] if j < len(self.offsets) else self.total
        b = bisect.bisect_right(self.block_starts, start) - 1
        pos, csize, doff, dsize = self.blocks[b]
        self.f.seek(pos)
        raw = self.f.read(csize)
        kind = raw[:4]
        if kind == b"\x02\x00\x00\x00":
            data = zlib.decompress(raw[8:])
        elif kind == b"\x00\x00\x00\x00":
            data = raw[8:]
        else:
            raise RuntimeError("LZO blocks are not handled by this baseline")
        return data[start - doff:end - doff].rstrip(b"\x00").decode("utf-8", "ignore")

    def lookup(self, q):
        out = []
        for i in self.index.get(q.lower(), []):
            body = self.record(i)
            if body.lstrip().startswith("@@@LINK="):
                t = body.lstrip()[8:].splitlines()[0].strip()
                for j in self.index.get(t.lower(), []):
                    out.append(self.record(j))
            else:
                out.append(body)
        return out

    def prefix(self, p, limit=20):
        p = p.lower()
        out = []
        for _, key in self.mdx._key_list:
            k = key.decode("utf-8", "ignore")
            if k.lower().startswith(p):
                out.append(k)
                if len(out) >= limit:
                    break
        return out


def main():
    path, qpath, outpath = sys.argv[1], sys.argv[2], sys.argv[3]
    runs = int(sys.argv[4]) if len(sys.argv) > 4 else 5
    q = json.load(open(qpath, encoding="utf-8"))

    ctor, full = [], []
    for _ in range(runs):
        t = time.perf_counter()
        MDX(path)
        ctor.append(time.perf_counter() - t)
        t = time.perf_counter()
        Plain(path)
        full.append(time.perf_counter() - t)
    p = Plain(path)

    exact = []
    for k in q["exact"]:
        t = time.perf_counter()
        p.lookup(k)
        exact.append(time.perf_counter() - t)

    prefix = []
    for k in q["prefixes"]:
        t = time.perf_counter()
        p.prefix(k)
        prefix.append(time.perf_counter() - t)

    res = {"open_ctor": summary(ctor), "open_with_index": summary(full),
           "exact": summary(exact), "prefix": summary(prefix)}
    json.dump(res, open(outpath, "w"), indent=2)
    for k, v in res.items():
        print(f"{k:16} median {v['median_us']/1000:10.2f} ms   p99 {v['p99_us']/1000:10.2f} ms")


if __name__ == "__main__":
    main()
