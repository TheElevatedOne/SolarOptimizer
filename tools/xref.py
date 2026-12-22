"""xref.py <exe> <string> [before] [after] [--narrow]
Find UTF-16 (default) or ASCII string, list code refs (rip-relative lea/mov), disassemble around them.
Builds/loads a cached index of all rip-relative references in .text."""
import sys, os, struct, pickle, re
import pefile
from capstone import Cs, CS_ARCH_X86, CS_MODE_64

exe = sys.argv[1]; s = sys.argv[2]
before = int(sys.argv[3]) if len(sys.argv) > 3 else 40
after = int(sys.argv[4]) if len(sys.argv) > 4 else 80
narrow = '--narrow' in sys.argv
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
secs = [(s_.PointerToRawData, base + s_.VirtualAddress, s_.SizeOfRawData, s_.Name.rstrip(b'\0')) for s_ in pe.sections]
def off2va(o):
    for fo, va, sz, n in secs:
        if fo <= o < fo + sz: return va + o - fo
def va2off(v):
    for fo, va, sz, n in secs:
        if va <= v < va + sz: return fo + v - va
text = next(x for x in secs if x[3] == b'.text')
cache = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'riprefs.pkl')
if os.path.exists(cache):
    refs = pickle.load(open(cache, 'rb'))
else:
    # cheap scan: any 4-byte disp following a modrm with mod=00 rm=101 (rip-rel) for common opcodes
    refs = {}
    t = data[text[0]:text[0] + text[2]]
    for m in re.finditer(rb'[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]', t):
        i = m.start(); disp = struct.unpack_from('<i', t, i + 3)[0]
        tgt = text[1] + i + 7 + disp
        refs.setdefault(tgt, []).append(text[1] + i)
    pickle.dump(refs, open(cache, 'wb'))

pat = s.encode('utf-16-le' if not narrow else 'latin-1') + (b'\0\0' if not narrow else b'\0')
cs = Cs(CS_ARCH_X86, CS_MODE_64)
# functions from pdata for start lookup
pd = next(x for x in pe.sections if x.Name.startswith(b'.pdata')).get_data()
starts = sorted(struct.unpack_from('<I', pd, i)[0] + base for i in range(0, len(pd) - 12, 12) if struct.unpack_from('<I', pd, i)[0])
import bisect
for m in re.finditer(re.escape(pat), data):
    o = m.start()
    if not narrow and o % 2: continue
    va = off2va(o)
    # make sure it's string start
    prev = data[o - 2:o] if not narrow else data[o - 1:o]
    if prev not in (b'\0\0', b'\0'): continue
    for r in refs.get(va, []):
        fs = starts[bisect.bisect_right(starts, r) - 1]
        print(f'== str @{va:#x} ref @{r:#x} (func {fs:#x})')
        st = max(fs, r - before)
        # disassemble from func start to keep alignment, print window
        code = data[va2off(fs):va2off(r) + after]
        for ins in cs.disasm(code, fs):
            if ins.address >= r - before:
                print(f'  {ins.address:#x}: {ins.mnemonic} {ins.op_str}')
