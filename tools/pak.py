"""Minimal UE4 pak v9 reader: list / extract with AES index + data decryption, zlib blocks.
usage: SOLAR_PAK_KEY=<64 hex digits> pak.py <pak> list [regex] | extract <outdir> <regex>"""
import sys, struct, zlib, re, os
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

# The game's pak key is not kept in this file: give it as 64 hex digits in SOLAR_PAK_KEY.
try:
    KEY = bytes.fromhex(os.environ['SOLAR_PAK_KEY'])
    assert len(KEY) == 32
except (KeyError, ValueError, AssertionError):
    sys.exit('pak.py: set SOLAR_PAK_KEY to the pak\'s AES-256 key (64 hex digits)')
def dec(b): return Cipher(algorithms.AES(KEY), modes.ECB()).decryptor().update(b)

class R:
    def __init__(s, b): s.b, s.p = b, 0
    def u(s, f):
        v = struct.unpack_from(f, s.b, s.p); s.p += struct.calcsize(f); return v if len(v) > 1 else v[0]
    def fstr(s):
        n = s.u('<i')
        if n == 0: return ''
        if n < 0:
            r = s.b[s.p:s.p - 2 * n].decode('utf-16-le'); s.p += -2 * n
        else:
            r = s.b[s.p:s.p + n].decode('latin-1'); s.p += n
        return r.rstrip('\0')

def entry(r):
    off, size, usize, cm = r.u('<QQQI'); r.p += 20
    blocks = []
    if cm:
        for _ in range(r.u('<I')): blocks.append(r.u('<QQ'))
    flags, bsz = r.u('<BI')
    return dict(off=off, size=size, usize=usize, cm=cm, blocks=blocks, enc=flags & 1, bsz=bsz)

def open_pak(path):
    f = open(path, 'rb'); sz = os.path.getsize(path)
    f.seek(sz - 222); ft = f.read(222)
    enc = ft[16]; _, ver, ioff, isz = struct.unpack_from('<IIQQ', ft, 17)
    f.seek(ioff); idx = f.read(isz)
    if enc: idx = dec(idx)
    r = R(idx); mount = r.fstr(); n = r.u('<i')
    files = {}
    for _ in range(n):
        name = r.fstr(); files[name] = entry(r)
    return f, mount, files

def read(f, e):
    if not e['cm']:
        f.seek(e['off'] + 0); # header precedes data
        hdr = 8 * 3 + 4 + 20 + 1 + 4
        f.seek(e['off'] + hdr); raw = f.read((e['size'] + 15) & ~15 if e['enc'] else e['size'])
        if e['enc']: raw = dec(raw)
        return raw[:e['size']]
    out = []
    for a, b in e['blocks']:
        f.seek(e['off'] + a); n = b - a
        raw = f.read((n + 15) & ~15 if e['enc'] else n)
        if e['enc']: raw = dec(raw)
        out.append(zlib.decompress(raw[:n]))
    return b''.join(out)

if __name__ == '__main__':
    f, mount, files = open_pak(sys.argv[1])
    if sys.argv[2] == 'list':
        rx = re.compile(sys.argv[3] if len(sys.argv) > 3 else '')
        print('#', mount, len(files))
        for k, e in files.items():
            if rx.search(k): print(e['usize'], k)
    else:
        outd, rx = sys.argv[3], re.compile(sys.argv[4])
        for k, e in files.items():
            if rx.search(k):
                p = os.path.join(outd, k); os.makedirs(os.path.dirname(p), exist_ok=True)
                open(p, 'wb').write(read(f, e))
