#!/usr/bin/env python3
"""perftop.py <exe> <image base, hex> [names.toml] [top N] < `perf script -F comm,tid,ip`

Groups the samples of a Linux `perf` recording of the game by thread and by function of the exe. perf cannot
name code in a Windows exe, so the function a sample is in comes from the exe's exception table (.pdata),
and its name, if it has one, from tools/names.toml (`"0x1234560" = "Name"`, keyed by the function's RVA).
"""
import bisect, collections, re, struct, sys
import pefile

exe = sys.argv[1]
names_file = sys.argv[3] if len(sys.argv) > 3 and sys.argv[3] else None
top = int(sys.argv[4]) if len(sys.argv) > 4 else 25
pe = pefile.PE(exe, fast_load=True)
# Where the exe is loaded in the recorded process (it is relocated): the start of its first mapping.
base = int(sys.argv[2], 16)
size = pe.OPTIONAL_HEADER.SizeOfImage
pdata = next(s for s in pe.sections if s.Name.startswith(b'.pdata')).get_data()
funcs = sorted(set(struct.unpack_from('<I', pdata, i)[0] for i in range(0, len(pdata) - 11, 12)) - {0})
names = {}
if names_file:
    for line in open(names_file):
        m = re.match(r'\s*"?(0x[0-9a-fA-F]+)"?\s*=\s*"(.*)"', line)
        if m:
            names[int(m.group(1), 16)] = m.group(2)


def group(comm):
    comm = comm.strip()
    if comm.startswith('Solar-Win64'):
        return 'GameThread'
    return re.sub(r'[\s\d]+$', '', comm)


per_thread = collections.Counter()
per_func = collections.defaultdict(collections.Counter)
total = 0
for line in sys.stdin:
    m = re.match(r'\s*(.+?)\s+(\d+)\s+([0-9a-f]+)\s*$', line)
    if not m:
        continue
    total += 1
    thread, ip = group(m.group(1)), int(m.group(3), 16)
    per_thread[thread] += 1
    if base <= ip < base + size:
        rva = ip - base
        per_func[thread][funcs[bisect.bisect_right(funcs, rva) - 1]] += 1
    else:
        per_func[thread][-1] += 1

print(f'{total} samples')
for thread, n in per_thread.most_common(8):
    print(f'\n== {thread}: {100 * n / total:.1f}% of all samples')
    for rva, c in per_func[thread].most_common(top):
        label = 'outside the exe (DXVK, driver, Wine)' if rva < 0 else f'{rva:#09x} {names.get(rva, "")}'
        print(f'  {100 * c / n:5.1f}%  {label}')
