import struct, sys
d = open(sys.argv[1], 'rb').read()
sig, ver, nstreams, dir_rva = struct.unpack_from('<4sIII', d, 0)
streams = {}
for i in range(nstreams):
    t, size, rva = struct.unpack_from('<III', d, dir_rva + 12 * i)
    streams.setdefault(t, []).append((size, rva))
print('streams', {k: len(v) for k, v in streams.items()})

def ustr(rva):
    n = struct.unpack_from('<I', d, rva)[0]
    return d[rva + 4:rva + 4 + n].decode('utf-16-le')

mods = []
if 4 in streams:
    size, rva = streams[4][0]
    n = struct.unpack_from('<I', d, rva)[0]
    for i in range(n):
        base, msize, csum, ts, name_rva = struct.unpack_from('<QIIII', d, rva + 4 + i * 108)
        mods.append((base, msize, ustr(name_rva)))

def where(addr):
    for base, size, name in mods:
        if base <= addr < base + size:
            return f'{name.split(chr(92))[-1]}+{addr - base:#x}'
    return f'{addr:#x}'

if 6 in streams:
    size, rva = streams[6][0]
    tid, _ = struct.unpack_from('<II', d, rva)
    code, flags, rec, addr, nparams = struct.unpack_from('<IIQQI', d, rva + 8)
    params = struct.unpack_from('<15Q', d, rva + 8 + 4 + 4 + 8 + 8 + 4 + 4)
    print(f'exception thread {tid}: code {code:#x} flags {flags:#x} at {where(addr)}')
    print('params', [hex(p) for p in params[:nparams]])
    # thread context rva follows the record (size 152)
    ctx_size, ctx_rva = struct.unpack_from('<II', d, rva + 8 + 152)
    ctx = d[ctx_rva:ctx_rva + ctx_size]
    # x64 CONTEXT: Rax at 0x78 .. R15 at 0xF0, Rip at 0xF8
    names = ['rax','rcx','rdx','rbx','rsp','rbp','rsi','rdi','r8','r9','r10','r11','r12','r13','r14','r15']
    regs = struct.unpack_from('<16Q', ctx, 0x78)
    rip = struct.unpack_from('<Q', ctx, 0xF8)[0]
    print('rip', where(rip))
    for n, v in zip(names, regs):
        print(f'  {n}={v:#018x} {where(v) if any(b<=v<b+s for b,s,_ in mods) else ""}')
    # stack
    rsp = regs[4]
    if 5 in streams:
        size5, rva5 = streams[5][0]
        n = struct.unpack_from('<I', d, rva5)[0]
    # Memory64 list (stream 9)
    if 9 in streams:
        size9, rva9 = streams[9][0]
        n, base_rva = struct.unpack_from('<QQ', d, rva9)
        cur = base_rva
        for i in range(n):
            start, length = struct.unpack_from('<QQ', d, rva9 + 16 + 16 * i)
            if start <= rsp < start + length:
                off = cur + (rsp - start)
                print('stack return addresses:')
                shown = 0
                for j in range(0, 0x600, 8):
                    if off + j + 8 > len(d):
                        break
                    v = struct.unpack_from('<Q', d, off + j)[0]
                    if any(b <= v < b + s for b, s, _ in mods):
                        print(f'  [rsp+{j:#x}] {where(v)}')
                        shown += 1
                        if shown > 25:
                            break
                break
            cur += length
    elif 5 in streams:
        size5, rva5 = streams[5][0]
        n = struct.unpack_from('<I', d, rva5)[0]
        for i in range(n):
            start, dsz, drva = struct.unpack_from('<QII', d, rva5 + 4 + 16 * i)
            if start <= rsp < start + dsz:
                off = drva + (rsp - start)
                print('stack return addresses:')
                shown = 0
                for j in range(0, min(0x800, start + dsz - rsp), 8):
                    v = struct.unpack_from('<Q', d, off + j)[0]
                    if any(b <= v < b + s for b, s, _ in mods):
                        print(f'  [rsp+{j:#x}] {where(v)}')
                        shown += 1
                        if shown > 25:
                            break
                break
print('modules:', [(n.split(chr(92))[-1], hex(b)) for b, s, n in mods][:6])
