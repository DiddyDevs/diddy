#!/usr/bin/env python3
"""Turns the CPU samples of Diddy (feature `profiling`) into flame graphs and a list of hot spots.

    flame.py <out> <samples>...     writes <out>.folded and <out>.svg (the main thread),
                                    the same as <out>.background for all others (the picture
                                    without the software renderer's) and <out>.hot.json

Several files of samples are added up; they may be of several runs of the same program. Needs
`llvm-symbolizer` (or its path in LLVM_SYMBOLIZER); Python's standard library otherwise.
"""

import collections
import concurrent.futures
import functools
import html
import json
import os
import re
import shutil
import struct
import subprocess
import sys

MAX_DEPTH = 768
# Each needs about a GB for the program of the app.
JOBS = min(6, os.cpu_count() or 1)
OURS = re.compile(r"(?:^|/)(crates/diddy[^ ]*)$")
VENDORED = re.compile(r"(?:^|/)(vendor/[^ ]*)$")
MODULE = re.compile(r"([\w-]+?)(?:-\d[\w.+-]*)?/src/([\w/]+)\.rs$")
LEAVES = re.compile(r"mem(cpy|move|set|cmp)|str(len|cmp|chr)|memchr|bcmp")


def segments(path):
    """(offset, size, address) of what an ELF file has loaded."""
    with open(path, "rb") as file:
        head = file.read(64)
        if head[:5] != b"\x7fELF\x02":
            return []
        start, = struct.unpack_from("<Q", head, 32)
        size, count = struct.unpack_from("<HH", head, 54)
        file.seek(start)
        table = file.read(size * count)
    found = []
    for at in range(0, len(table), size):
        kind, _, offset, address, _, length = struct.unpack_from("<IIQQQQ", table, at)
        if kind == 1:
            found.append((offset, length, address))
    return found


@functools.cache
def short(name):
    """A function without its hash and type arguments."""
    name = re.sub(r"::h[0-9a-f]{16}$", "", name).replace(";", ",")
    out, depth, at = [], 0, 0
    while at < len(name):
        if depth == 0 and name.startswith("::<", at):
            depth, at = 1, at + 3
            continue
        letter = name[at]
        if depth:
            depth += (letter == "<") - (letter == ">" and name[at - 1] != "-")
        else:
            out.append(letter)
        at += 1
    return re.sub(r"(?<=\w)<.*>$", "", "".join(out))


def full(name, path):
    """Inlined functions come without their module, which their file tells."""
    found = "::" not in name and MODULE.search(path)
    if not found:
        return name
    parts = [found[1].replace("-", "_"), *found[2].split("/")]
    return "::".join([part for part in parts if part not in ("lib", "mod", "main")] + [name])


class Names:
    """Looks addresses up, each once per program file."""

    def __init__(self):
        tool = os.environ.get("LLVM_SYMBOLIZER") or shutil.which("llvm-symbolizer")
        if not tool:
            sys.exit("llvm-symbolizer is missing (see LLVM_SYMBOLIZER)")
        self.tool, self.known = tool, {}

    def learn(self, profiles):
        """Looks up all that these files of samples need, several at a time."""
        wanted = collections.defaultdict(set)
        with concurrent.futures.ProcessPoolExecutor(JOBS) as pool:
            for found in pool.map(addresses, profiles):
                for path, some in found.items():
                    wanted[path] |= some
        asked = []
        for path, some in wanted.items():
            new = sorted(a for a in some if (path, a) not in self.known)
            if os.path.exists(path):
                # Neighbours stay together: they are of the same source, which is read once.
                size = max(1000, -(-len(new) // JOBS))
                asked.extend((path, new[at:at + size]) for at in range(0, len(new), size))
        with concurrent.futures.ThreadPoolExecutor(JOBS) as pool:
            for (path, some), lines in zip(asked, pool.map(lambda of: self.ask(*of), asked)):
                for address, line in zip(some, lines, strict=True):
                    self.known[path, address] = self.symbols(line)

    def ask(self, path, some):
        command = [self.tool, f"--obj={path}", "--inlines", "--demangle", "--output-style=JSON"]
        reply = subprocess.run(command, input="\n".join(map(hex, some)) + "\n",
                               capture_output=True, text=True, check=True)
        return reply.stdout.splitlines()

    @staticmethod
    def symbols(line):
        """Innermost first, like the stacks."""
        frames = []
        for symbol in json.loads(line).get("Symbol", []):
            name = symbol.get("FunctionName")
            if name:
                file = symbol.get("FileName", "")
                frames.append((full(short(name), file), file, symbol.get("Line", 0)))
        return frames

    def frames(self, path, address):
        return self.known.get((path, address)) or [(f"[{os.path.basename(path)}]", "", 0)]


def group(process, process_name, thread, name):
    """Threads that do the same have one name."""
    if thread == process:
        return "main"
    # Threads without a name inherit that of who started them, mostly lavapipe's.
    if name == process_name:
        return "unnamed"
    return re.sub(r"[-:# ]*\d+(/\d+)?$", "", name) or "unnamed"


# Software Vulkan: a graphics card does this work elsewhere.
RENDERER = re.compile(r"llvmpipe|WSI swapchain|\S*:(disk|sh|gdrv)")


class Profile:
    def __init__(self, path):
        self.maps, self.threads, self.samples, self.pid, self.head = [], {}, [], 0, {}
        with open(path) as file:
            for line in file:
                kind, _, rest = line.rstrip("\n").partition(" ")
                if kind == "map":
                    parts = rest.split(None, 5)
                    low, high = (int(x, 16) for x in parts[0].split("-"))
                    name = parts[5] if len(parts) > 5 else "[anonymous]"
                    self.maps.append((low, high, int(parts[2], 16), name))
                elif kind == "thread":
                    thread, used, *name = rest.split(" ", 2)
                    self.threads[int(thread)] = (int(used), name[0] if name else "")
                elif kind == "sample":
                    at, thread, name, top, *stack = rest.split(" ")
                    name = bytes.fromhex(name).split(b"\0")[0].decode(errors="replace")
                    self.samples.append((int(at), int(thread), name, int(top, 16),
                                         [int(x, 16) for x in stack]))
                else:
                    self.head[kind] = rest
        self.pid = int(self.head["pid"])
        self.segments = {}

    def locate(self, address):
        for low, high, offset, path in self.maps:
            if low <= address < high:
                if not path.startswith("/"):
                    return path, 0
                if path not in self.segments:
                    exists = os.path.exists(path)
                    self.segments[path] = segments(path) if exists else []
                where = address - low + offset
                for start, size, virtual in self.segments[path]:
                    if start <= where < start + size:
                        return path, where - start + virtual
                return path, where
        return "[unknown]", 0

    def group(self, thread, name):
        return group(self.pid, self.threads.get(self.pid, (0, ""))[1], thread, name)

    def places(self):
        """Where each address of the samples is: {address: (file, address in it)}."""
        found = set()
        for _, _, _, top, stack in self.samples:
            # A caller is where it goes on, which may be the next line already.
            found.update((stack[0], top - 1, *(caller - 1 for caller in stack[1:])))
        return {address: self.locate(address) for address in found}


def addresses(path):
    """{file: addresses in it} of a file of samples."""
    found = collections.defaultdict(set)
    for file, address in Profile(path).places().values():
        found[file].add(address)
    return dict(found)


def read(paths, names):
    """[(group, frames from the outermost in)] and what the profiles say about themselves."""
    stacks, facts = [], []
    for path in paths:
        profile = Profile(path)
        places, cut = profile.places(), 0
        for _, thread, name, top, stack in profile.samples:
            group = profile.group(thread, name)
            frames = list(names.frames(*places[stack[0]]))
            callers = stack[1:]
            # Such a function sets up no frame, so its caller is only on top of the stack.
            if LEAVES.search(frames[0][0]) and callers[:1] != [top]:
                if places[top - 1][0].startswith("/"):
                    callers = [top, *callers]
            for caller in callers:
                frames.extend(names.frames(*places[caller - 1]))
            cut += len(stack) >= MAX_DEPTH
            stacks.append((group, frames[::-1]))
        used = collections.Counter()
        for thread, (time, name) in profile.threads.items():
            used[profile.group(thread, name)] += time
        facts.append({"file": os.path.basename(path), "samples": len(profile.samples),
                      "cut_off": cut, "duration_us": int(profile.head["duration_us"]),
                      "cpu_us": dict(used.most_common())})
    return stacks, facts


@functools.cache
def our_place(path):
    found = OURS.search(path)
    return found and found.group(1)


@functools.cache
def vendored_place(path):
    found = VENDORED.search(path)
    return found and found.group(1)


def hot_spots(stacks, limit=60):
    """Where the samples of `stacks` are, by function of ours."""
    total = len(stacks)
    inclusive, nearest = collections.Counter(), collections.Counter()
    lines = collections.defaultdict(collections.Counter)
    callers = collections.defaultdict(collections.Counter)
    below = collections.defaultdict(collections.Counter)
    libraries, leaves = collections.Counter(), collections.Counter()
    everything = collections.Counter()
    for stack in stacks:
        seen, last, last_at = set(), None, 0
        everything.update(sorted({name for name, _, _ in stack}))
        for at, (name, path, line) in enumerate(stack):
            ours = our_place(path)
            if not ours:
                continue
            key = (name, ours)
            if key not in seen:
                seen.add(key)
                lines[key][line] += 1
                callers[key][last[0] if last else "-"] += 1
            last, last_at = key, at
        for key in sorted(seen):
            inclusive[key] += 1
        if last:
            nearest[last] += 1
            for name in sorted({name for name, _, _ in stack[last_at + 1:]}):
                below[last][name] += 1
        else:
            libraries.update(sorted({name for name, _, _ in stack}))
        if stack:
            leaves[stack[-1][0]] += 1
    def share(count):
        return round(100 * count / total, 2) if total else 0
    def entry(key):
        name, path = key
        return {"function": name, "place": f"{path}:{lines[key].most_common(1)[0][0]}",
                "inclusive": share(inclusive[key]), "nearest": share(nearest[key]),
                "samples": inclusive[key],
                "callers": [f"{who} {share(n)}" for who, n in callers[key].most_common(3)],
                "below": [f"{what} {share(n)}" for what, n in below[key].most_common(8)]}
    return {"samples": total,
            "inclusive": [entry(key) for key, _ in inclusive.most_common(limit)],
            "nearest": [entry(key) for key, _ in nearest.most_common(limit)],
            "everything": [f"{name} {share(n)}" for name, n in everything.most_common(150)],
            "without_ours": [f"{name} {share(n)}" for name, n in libraries.most_common(25)],
            "leaves": [f"{name} {share(n)}" for name, n in leaves.most_common(25)]}


@functools.cache
def crate(frame):
    name, path, _ = frame
    place = our_place(path) or vendored_place(path)
    return place or re.split(r"::|\W", name.lstrip("<&("), maxsplit=1)[0]


def compact(stack):
    """Of a long run of frames of one library only the ends, or GPUI's nesting hides the rest."""
    out, at = [], 0
    while at < len(stack):
        end = at
        while end < len(stack) and crate(stack[end]) == crate(stack[at]):
            end += 1
        run = stack[at:end]
        ours = our_place(stack[at][1])
        if ours or len(run) <= 3:
            out.extend(run)
        else:
            out.extend([run[0], (f"… {len(run) - 2} more of {crate(run[0])}", "", 0), run[-1]])
        at = end
    return out


SCRIPT = """
const W=1200,all=[...document.querySelectorAll('g.f')].map(g=>({g,r:g.querySelector('rect'),
t:g.querySelector('text'),x:+g.dataset.x,w:+g.dataset.w,d:+g.dataset.d,n:g.dataset.n}));
function zoom(x,w,d){for(const f of all){const on=f.d<d?(f.x<=x+1e-9&&f.x+f.w>=x+w-1e-9)
:(f.x>=x-1e-9&&f.x+f.w<=x+w+1e-9);f.g.style.display=on?'':'none';if(!on)continue;
const a=Math.max(0,(f.x-x)/w)*W,b=Math.min(1,(f.x+f.w-x)/w)*W;f.r.setAttribute('x',a);
f.r.setAttribute('width',Math.max(.3,b-a));f.t.setAttribute('x',a+3);
const c=Math.floor((b-a-6)/6.2);f.t.textContent=c<3?'':f.n.length>c?f.n.slice(0,c-1)+'…':f.n;}}
for(const f of all)f.g.onclick=()=>zoom(f.x,f.w,f.d);zoom(0,1,0);
document.getElementById('find').onclick=()=>{const q=prompt('Function (regular expression)');
if(q===null)return;const e=new RegExp(q,'i');for(const f of all)
f.r.style.fill=q&&e.test(f.n)?'#c0f':'';};
"""


def svg(path, title, stacks):
    """An interactive flame graph: a click zooms, a tooltip has the numbers."""
    tree = {"n": 0, "c": {}}
    for stack in stacks:
        node = tree
        node["n"] += 1
        for name, file, _ in compact(stack):
            place = our_place(file) or vendored_place(file) or ""
            node = node["c"].setdefault((name, place), {"n": 0, "c": {}})
            node["n"] += 1
    total, boxes, deepest = max(1, tree["n"]), [], 0
    waiting = [(("all", ""), tree, 0, 0)]
    while waiting:
        (name, file), node, x, depth = waiting.pop()
        # Narrower than a third of a pixel.
        if node["n"] / total < 1 / 3600:
            continue
        deepest = max(deepest, depth)
        boxes.append((name, file, node["n"], x, depth))
        for key, child in sorted(node["c"].items(), key=lambda item: item[0]):
            waiting.append((key, child, x, depth + 1))
            x += child["n"]
    height = (deepest + 1) * 16 + 50
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 {height}" '
           'font-family="monospace" font-size="11"><style>g.f{cursor:pointer}'
           '.o rect{fill:#f2764b}.v rect{fill:#e8b64c}.l rect{fill:#b9c7d6}'
           'g.f rect{stroke:#fff;stroke-width:.4}</style>'
           f'<rect width="1200" height="{height}" fill="#fff"/><text x="6" y="16" '
           f'font-size="13">{html.escape(title)}: {tree["n"]} samples. Orange: our crates, '
           'yellow: vendored, grey: libraries.</text>'
           '<text id="find" x="1150" y="16" style="cursor:pointer">Search</text>']
    for name, file, count, x, depth in boxes:
        kind = "v" if file.startswith("vendor") else "o" if file else "l"
        y = height - 20 - depth * 16
        label = html.escape(name, quote=True)
        left, wide = x / total, count / total
        out.append(f'<g class="f {kind}" data-x="{left:.6f}" data-w="{wide:.6f}" '
                   f'data-d="{depth}" data-n="{label}"><title>{label} {html.escape(file)} '
                   f'({count} samples, {100 * wide:.2f}%)</title><rect x="{left * 1200:.1f}" '
                   f'y="{y}" width="{max(.3, wide * 1200):.1f}" height="15"/>'
                   f'<text x="{left * 1200 + 3:.1f}" y="{y + 11}"/></g>')
    out.append(f"<script><![CDATA[{SCRIPT}]]></script></svg>")
    with open(path, "w") as file:
        file.write("\n".join(out))


def write_all(wanted):
    """`wanted`: {out: files of samples}. Yields each `out` with its hot spots."""
    names = Names()
    names.learn([path for paths in wanted.values() for path in paths])
    with concurrent.futures.ProcessPoolExecutor(JOBS, initializer=know, initargs=[names]) as pool:
        yield from zip(wanted, pool.map(write, wanted.keys(), wanted.values()))


KNOWN = None


def know(names):
    """The names for `write` in this process."""
    global KNOWN
    KNOWN = names


def write(out, paths):
    stacks, facts = read(paths, KNOWN)
    for path, main in ((f"{out}.folded", True), (f"{out}.background.folded", False)):
        folded = collections.Counter(
            ";".join([group, *(name for name, _, _ in stack)])
            for group, stack in stacks if (group == "main") == main)
        with open(path, "w") as file:
            for stack, count in sorted(folded.items()):
                file.write(f"{stack} {count}\n")
    main = [stack for group, stack in stacks if group == "main"]
    others = [(group, stack) for group, stack in stacks
              if group != "main" and not RENDERER.match(group)
              and not any(name == "[libvulkan_lvp.so]" for name, _, _ in stack)]
    title = os.path.basename(out)
    svg(f"{out}.svg", f"{title}, main thread", main)
    svg(f"{out}.background.svg", f"{title}, other threads without the renderer's",
        [[(group, "", 0), *stack] for group, stack in others])
    hot = {"runs": facts, "samples_by_thread": dict(collections.Counter(
               group for group, _ in stacks).most_common()),
           "main": hot_spots(main), "background": hot_spots([stack for _, stack in others])}
    with open(f"{out}.hot.json", "w") as file:
        json.dump(hot, file, indent=1, ensure_ascii=False)
    return hot


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    list(write_all({sys.argv[1]: sys.argv[2:]}))
