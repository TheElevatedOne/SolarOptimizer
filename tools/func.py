#!/usr/bin/env python3
"""func.py <exe> <rva>... [--depth N] [--start]

What a function of the exe refers to, for working out what it is: the text constants it uses, the functions
it calls (named where tools/names.toml or the generated names know them) and the vtable offsets of its
indirect calls. --depth 1 also lists the text constants of the functions it calls.
--start only prints where the function that holds each address begins.
"""
import bisect, os, re, struct, sys
import pefile
from capstone import Cs, CS_ARCH_X86, CS_MODE_64

args = sys.argv[1:]
depth = 0
if '--depth' in args:
    i = args.index('--depth'); depth = int(args[i + 1]); del args[i:i + 2]
exe = args[0]
pe = pefile.PE(exe, fast_load=True)
data = open(exe, 'rb').read()
base = pe.OPTIONAL_HEADER.ImageBase
sections = [(s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.Name.rstrip(b'\0').decode()) for s in pe.sections]
pdata = next(s for s in pe.sections if s.Name.startswith(b'.pdata')).get_data()
entries = sorted(struct.unpack_from('<III', pdata, i) for i in range(0, len(pdata) - 11, 12))
starts = [e[0] for e in entries]
cs = Cs(CS_ARCH_X86, CS_MODE_64)


def start_of(rva):
    """Start of the function that holds an address: big functions are split, each part points to its parent."""
    i = bisect.bisect_right(starts, rva) - 1
    entry = entries[i] if i >= 0 else None
    if entry is None or not entry[0] <= rva < entry[1]:
        return rva
    while True:
        head = pe.get_data(entry[2], 4)
        if not (head[0] >> 3) & 4:
            return entry[0]
        entry = struct.unpack('<III', pe.get_data(entry[2] + 4 + 2 * (head[2] + (head[2] & 1)), 12))


if '--start' in args:
    for a in args[1:]:
        if a != '--start':
            print(format(start_of(int(a, 16)), 'x'))
    sys.exit()

names = {}
rig = os.environ.get('SOLAR_RIG', os.path.expanduser('~/workdir/modding/solar/.rig'))
for path in (os.path.join(rig, 'names.generated.toml'), os.path.join(os.path.dirname(os.path.abspath(__file__)), 'names.toml')):
    if os.path.exists(path):
        for line in open(path):
            m = re.match(r'\s*"?(0x[0-9a-fA-F]+)"?\s*=\s*"(.*)"\s*$', line)
            if m:
                names[int(m.group(1), 16)] = m.group(2)


def offset(rva):
    for va, size, raw, _ in sections:
        if va <= rva < va + size:
            return raw + rva - va


def section(rva):
    for va, size, _, name in sections:
        if va <= rva < va + size:
            return name


def text_at(rva):
    at = offset(rva)
    if at is None or section(rva) not in ('.rdata', '.data'):
        return None
    wide = data[at:at + 400].split(b'\0\0\0')[0]
    if len(wide) >= 8 and all(b == 0 for b in wide[1::2][:len(wide) // 2]):
        try:
            s = (wide + b'\0').decode('utf-16-le').rstrip('\0')
            if s.isprintable() and len(s) >= 4:
                return 'L"' + s[:90] + '"'
        except UnicodeDecodeError:
            pass
    narrow = data[at:at + 200].split(b'\0')[0]
    if len(narrow) >= 5 and all(32 <= b < 127 for b in narrow):
        return '"' + narrow[:90].decode() + '"'


def root(index):
    """The start of the function an entry of the function table belongs to: the compiler splits a function
    into parts, each with its own entry chained to the first."""
    begin, _, unwind = entries[index]
    for _ in range(8):
        at = offset(unwind)
        if at is None or unwind & 1 or not (data[at] >> 3) & 4:
            break
        codes = (data[at + 2] + 1) & ~1
        begin, _, unwind = struct.unpack_from('<III', data, at + 4 + codes * 2)
    return begin


def body(rva):
    """The instructions of every part of the function, and its size."""
    i = bisect.bisect_right(starts, rva) - 1
    if i < 0 or entries[i][0] != rva:
        return list(cs.disasm(data[offset(rva):offset(rva) + 0x200], base + rva)), 0x200
    instructions, size = [], 0
    while i < len(entries) and root(i) == rva:
        begin, end, _ = entries[i]
        instructions += list(cs.disasm(data[offset(begin):offset(begin) + end - begin], base + begin))
        size += end - begin
        i += 1
    return instructions, size


def describe(rva, level, indent=''):
    instructions, size = body(rva)
    inside = {ins.address - base for ins in instructions}
    strings, calls, virtual = [], [], []
    for ins in instructions:
        m = re.search(r'\[rip ([+-]) (0x[0-9a-f]+)\]', ins.op_str)
        if m:
            target = ins.address + ins.size + (1 if m.group(1) == '+' else -1) * int(m.group(2), 16) - base
            s = text_at(target)
            if s and s not in strings:
                strings.append(s)
        if ins.mnemonic in ('call', 'jmp'):
            if ins.op_str.startswith('0x'):
                target = int(ins.op_str, 16) - base
                if target not in inside and target not in calls:
                    calls.append(target)
            else:
                m = re.match(r'qword ptr \[r\w+ \+ (0x[0-9a-f]+)\]$', ins.op_str)
                if m and ins.mnemonic == 'call':
                    virtual.append(int(m.group(1), 16))
    print(f'{indent}{rva:#x} {names.get(rva, "")}: {size} bytes, {len(calls)} calls')
    for s in strings[:14]:
        print(f'{indent}    {s}')
    if level == 0 and virtual:
        print(f'{indent}    virtual calls at offsets: {" ".join(hex(v) for v in sorted(set(virtual)))[:300]}')
    if level < depth:
        for target in calls[:60]:
            if offset(target) is not None and section(target) == '.text':
                describe(target, level + 1, indent + '  ')
    elif level == 0:
        print(f'{indent}    calls: {" ".join(names.get(c) or hex(c) for c in calls[:40])}')


for a in args[1:]:
    describe(int(a, 16), 0)
