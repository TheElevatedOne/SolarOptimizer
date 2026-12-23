#!/usr/bin/env python3
"""perftop.py modules <pid>                                  > modules.txt
perftop.py <modules.txt> [names.toml...] [--top N] [--thread NAME] < `perf script -F comm,tid,ip`

Groups the samples of a Linux `perf` recording of the game by thread and by function. perf cannot name code in a
Windows program, so the function a sample is in comes from the exception table (.pdata) of the exe or DLL it is in,
and its name, if it has one, from files of `"0x1234560" = "Name"`, keyed by the address of the function in the exe.
`modules` lists the Windows programs in the memory of the running game; Wine loads most of them without a trace
that perf could see.
"""
import bisect, collections, glob, os, re, struct, sys
import pefile


def modules(pid):
    """Every mapping that starts with a program header, and the file it came from."""
    game = os.path.realpath(f'/proc/{pid}/cwd')
    files = {}
    for path in glob.glob(os.path.expanduser('~/.local/share/Steam/steamapps/common/Solar Ash/**/*.[de][lx][le]'), recursive=True):
        with open(path, 'rb') as f:
            head = f.read(0x1000)
        nt = struct.unpack_from('<I', head, 0x3C)[0]
        if nt + 0x60 < len(head):
            files[head[nt + 8:nt + 12] + head[nt + 0x50:nt + 0x54]] = path
    with open(f'/proc/{pid}/mem', 'rb', 0) as memory:
        for line in open(f'/proc/{pid}/maps'):
            m = re.match(r'([0-9a-f]+)-[0-9a-f]+ r\S* \S+ \S+ \d+\s*(.*)', line)
            if not m or m[1].endswith('ffff'):
                continue
            start = int(m[1], 16)
            try:
                memory.seek(start)
                head = memory.read(0x1000)
            except (OSError, ValueError, OverflowError):
                continue
            if head[:2] != b'MZ':
                continue
            nt = struct.unpack_from('<I', head, 0x3C)[0]
            if nt + 0x60 > len(head) or head[nt:nt + 4] != b'PE\0\0':
                continue
            path = files.get(head[nt + 8:nt + 12] + head[nt + 0x50:nt + 0x54]) or m[2]
            print(f"{start:x} {struct.unpack_from('<I', head, nt + 0x50)[0]:x} {path or '?'}")


if sys.argv[1:2] == ['modules']:
    modules(int(sys.argv[2]))
    sys.exit()

args = sys.argv[1:]
def option(name, default):
    if name in args:
        i = args.index(name); value = args[i + 1]; del args[i:i + 2]; return value
    return default
top, only = int(option('--top', 25)), option('--thread', None)


class Module:
    def __init__(self, base, size, path):
        self.base, self.end, self.path = base, base + size, path
        self.name = os.path.basename(path)
        self.pe = self.entries = None

    def function(self, rva):
        """Start of the function at an address: big functions are split, each part points to its parent."""
        if self.entries is None:
            try:
                self.pe = pefile.PE(self.path, fast_load=True)
                table = self.pe.OPTIONAL_HEADER.DATA_DIRECTORY[3]
                raw = self.pe.get_data(table.VirtualAddress, table.Size)
                self.entries = sorted(struct.unpack_from('<III', raw, i) for i in range(0, len(raw) - 11, 12))
            except (OSError, pefile.PEFormatError):
                self.entries = []
            self.starts = [e[0] for e in self.entries]
            self.known = {}
        i = bisect.bisect_right(self.starts, rva) - 1
        if i < 0 or not self.starts[i] <= rva < self.entries[i][1]:
            return None
        if i not in self.known:
            entry = self.entries[i]
            for _ in range(8):
                head = self.pe.get_data(entry[2], 4)
                if len(head) < 4 or not (head[0] >> 3) & 4:
                    break
                entry = struct.unpack('<III', self.pe.get_data(entry[2] + 4 + 2 * (head[2] + (head[2] & 1)), 12))
            self.known[i] = entry[0]
        return self.known[i]


loaded = sorted((Module(int(b, 16), int(s, 16), p) for b, s, p in (l.rstrip('\n').split(' ', 2) for l in open(args[0]))), key=lambda m: m.base)
bases = [m.base for m in loaded]
names = {}
for path in args[1:]:
    if os.path.exists(path):
        for line in open(path):
            m = re.match(r'\s*"?(0x[0-9a-fA-F]+)"?\s*=\s*"(.*)"', line)
            if m:
                names[int(m[1], 16)] = m[2]


def place(ip):
    i = bisect.bisect_right(bases, ip) - 1
    if i < 0 or ip >= loaded[i].end:
        return 'Linux libraries', None
    module = loaded[i]
    return module.name, module.function(ip - module.base)


threads, libraries, functions, total = collections.Counter(), collections.defaultdict(collections.Counter), collections.defaultdict(collections.Counter), 0
for line in sys.stdin:
    m = re.match(r'\s*(.+?)\s+(\d+)\s+([0-9a-f]+)\s*$', line)
    if not m:
        continue
    total += 1
    thread = 'GameThread' if m[1].startswith('Solar-Win64') else re.sub(r'[\s\d]+$', '', m[1])
    library, function = place(int(m[3], 16))
    threads[thread] += 1
    libraries[thread][library] += 1
    functions[thread][library, function] += 1

print(f'{total} samples')
for thread, n in threads.most_common(9):
    if only and thread != only:
        continue
    print(f'\n== {thread}: {100 * n / total:.1f}% of all samples;', ', '.join(f'{k} {100 * v / n:.0f}%' for k, v in libraries[thread].most_common(6) if v * 100 > n))
    for (library, function), c in functions[thread].most_common(top):
        if function is None:
            label = f'{library}'
        elif library.lower().startswith('solar-win64'):
            label = f'{function:#09x} {names.get(function, "")}'
        else:
            label = f'{library}+{function:#x}'
        print(f'  {100 * c / n:5.1f}%  {label}')
