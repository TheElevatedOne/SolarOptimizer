"""disasm.py exe va [count]  - disassemble from va (count insns), annotate rip targets with wide strings"""
import sys
from capstone import *
d=open(sys.argv[1],'rb').read(); va=int(sys.argv[2],16); n=int(sys.argv[3]) if len(sys.argv)>3 else 60
secs=[(0x600,0x140001000,0x31af8fb),(0x31b0000,0x1431b1000,0x10041a0),(0x41b4200,0x1441b6000,0x27bc00)]
def off(v):
    for fo,b,s in secs:
        if b<=v<b+s: return fo+v-b
def ws(v):
    o=off(v)
    if o is None: return None
    e=o
    while d[e:e+2]!=b'\0\0' and e-o<300: e+=2
    try:
        s=d[o:e].decode('utf-16-le'); return s if s.isprintable() and len(s)>1 else None
    except: return None
cs=Cs(CS_ARCH_X86,CS_MODE_64)
for i,ins in enumerate(cs.disasm(d[off(va):off(va)+n*15],va)):
    if i>=n: break
    note=''
    if 'rip +' in ins.op_str or 'rip -' in ins.op_str:
        sgn=1 if 'rip +' in ins.op_str else -1
        disp=int(ins.op_str.split('rip ')[1][2:].split(']')[0],16)*sgn; tgt=ins.address+ins.size+disp
        s=ws(tgt); note=f'  ; {tgt:#x}'+(f' {s!r}' if s else '')
    print(f'{ins.address:#x}: {ins.mnemonic} {ins.op_str}{note}')
