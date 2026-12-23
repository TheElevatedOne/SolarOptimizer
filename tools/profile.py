#!/usr/bin/env python3
"""profile.py <SolarOptimizer.profile.txt> [options]

Reads the call stacks the mod's [Profile] wrote and prints, per thread, how much processor time it used per
frame and which functions that time is in.

  --top N           rows per table (default 30)
  --thread NAME     only threads whose name starts with NAME
  --callers FUNC    who calls FUNC, as a share of FUNC's samples (FUNC as printed: exe+1234abc or a name)
  --callees FUNC    what FUNC calls
  --tree FUNC       the call tree below FUNC, with each branch's share of the thread (--depth N, --min PERCENT)
  --waiting         the tables and the tree over the samples that ARE waiting: what a thread waits in
  --folded          write `thread;root;...;leaf count` lines instead, for a flame graph
  --names FILE      generated names (default: names.generated.toml in the rig directory)

Functions of the exe are named from tools/names.toml (`"0x1234abc" = "Name"`), the rest by module + offset.
A sample counts as waiting when its innermost frame is one of the system's wait calls; shares are of the
samples that are not waiting.
"""
import collections, os, re, sys

WAITS = re.compile(r'^(Nt|Zw)(Wait|Delay|RemoveIoCompletion|SignalAndWait|YieldExecution|UserMsgWait|UserGetMessage)'
                   r'|^RtlWaitOnAddress|^(Sleep|WaitFor|MsgWaitFor|SwitchToThread)')


def main():
    args = sys.argv[1:]

    def option(name, default=None, flag=False):
        if name not in args:
            return default
        i = args.index(name)
        if flag:
            del args[i]
            return True
        value = args[i + 1]
        del args[i:i + 2]
        return value

    top = int(option('--top', 30))
    only = option('--thread')
    callers, callees = option('--callers'), option('--callees')
    tree, tree_depth, tree_min = option('--tree'), int(option('--depth', 4)), float(option('--min', 1.0))
    folded = option('--folded', flag=True)
    waiting = bool(option('--waiting', flag=True))

    # Generated names first, so that the hand-made ones in names.toml replace them.
    names = {}
    rig = os.environ.get('SOLAR_RIG', os.path.expanduser('~/workdir/modding/solar/.rig'))
    for names_file in (option('--names', os.path.join(rig, 'names.generated.toml')),
                       os.path.join(os.path.dirname(os.path.abspath(__file__)), 'names.toml')):
        if os.path.exists(names_file):
            for line in open(names_file):
                m = re.match(r'\s*"?(0x[0-9a-fA-F]+)"?\s*=\s*"(.*)"\s*$', line)
                if m:
                    names[int(m.group(1), 16)] = m.group(2)

    path = args[0]
    info, threads, modules, frames, stacks = {}, {}, {}, {}, []
    for line in open(path, errors='replace'):
        f = line.split()
        if not f:
            continue
        if f[0] in ('seconds', 'frames', 'hz'):
            info[f[0]] = float(f[1])
        elif f[0] == 'thread':
            threads[int(f[1])] = dict(tid=f[2], cpu=float(f[3]), samples=int(f[4]), name=' '.join(f[5:]))
        elif f[0] == 'module':
            modules[f[1]] = ' '.join(f[3:])
        elif f[0] == 'frame':
            module, rva, export = f[2], int(f[3], 16), f[4]
            if module == '-':
                label, wait = 'not-a-windows-module', False
            else:
                name = modules[module]
                is_exe = name.lower().endswith('.exe')
                if is_exe:
                    label = names.get(rva) or f'exe+{rva:x}'
                elif export != '-':
                    label = f'{name}!{export}'
                else:
                    label = f'{name}+{rva:x}'
                wait = (not is_exe) and export != '-' and bool(WAITS.match(export))
            frames[int(f[1])] = (label, wait)
        elif f[0] == 'stack':
            stacks.append((int(f[1]), int(f[2]), [int(x) for x in f[3:]]))

    def group(name):
        return re.sub(r'[\s\d]+$', '', name) or name

    if folded:
        for slot, count, stack in stacks:
            print(';'.join([group(threads[slot]['name'])] + [frames[i][0] for i in stack]), count)
        return

    drawn = max(info.get('frames', 0), 1)
    print(f"{info.get('seconds', 0):.0f} s, {drawn:.0f} frames ({1000 * info.get('seconds', 0) / drawn:.2f} ms each), "
          f"{info.get('hz', 0):.0f} samples per second")
    groups = collections.defaultdict(lambda: dict(cpu=0.0, threads=0, samples=0, busy=0, awake=0, self=collections.Counter(),
                                                  total=collections.Counter(), near=collections.Counter()))
    for slot, t in threads.items():
        g = groups[group(t['name'])]
        g['cpu'] += t['cpu']
        g['threads'] += 1
    target = callers or callees
    for slot, count, stack in stacks:
        g = groups[group(threads[slot]['name'])]
        g['samples'] += count
        labels = [frames[i][0] for i in stack]
        g['awake'] += 0 if frames[stack[-1]][1] else count
        if frames[stack[-1]][1] != waiting:
            continue
        g['busy'] += count
        g['self'][labels[-1]] += count
        for label in set(labels):
            g['total'][label] += count
        if target and target in labels:
            seen = set()
            for i, label in enumerate(labels):
                if label != target:
                    continue
                other = (labels[i - 1] if i else '(thread start)') if callers else (labels[i + 1] if i + 1 < len(labels) else '(itself)')
                if other not in seen:
                    seen.add(other)
                    g['near'][other] += count

    if tree:
        # Per thread: samples by the path below the first occurrence of the function.
        paths = collections.defaultdict(collections.Counter)
        busy = collections.Counter()
        for slot, count, stack in stacks:
            if frames[stack[-1]][1] != waiting:
                continue
            name = group(threads[slot]['name'])
            busy[name] += count
            labels = [frames[i][0] for i in stack]
            if tree in labels:
                below = labels[labels.index(tree):][:tree_depth + 1]
                for n in range(1, len(below) + 1):
                    paths[name][tuple(below[:n])] += count
        for name, counter in paths.items():
            if only and not name.startswith(only):
                continue
            print(f'== {name}')

            def show(prefix):
                children = sorted(((p, c) for p, c in counter.items() if len(p) == len(prefix) + 1 and p[:len(prefix)] == prefix),
                                  key=lambda pc: -pc[1])
                for p, c in children:
                    share = 100 * c / busy[name]
                    if share >= tree_min:
                        print(f"{share:6.1f}%  {'  ' * (len(p) - 1)}{p[-1]}")
                        show(p)
            show(())
        return

    print(f"\n{'thread':<26}{'threads':>8}{'cpu ms/frame':>14}{'samples':>10}{'not waiting':>13}")
    order = sorted(groups.items(), key=lambda kv: -kv[1]['cpu'])
    for name, g in order:
        share = 100 * g['awake'] / g['samples'] if g['samples'] else 0
        print(f"{name:<26}{g['threads']:>8}{g['cpu'] / drawn:>14.2f}{g['samples']:>10}{share:>12.0f}%")
    for name, g in order:
        if only and not name.startswith(only):
            continue
        if not g['busy']:
            continue
        if target:
            if g['total'][target]:
                print(f"\n== {name}: {'callers' if callers else 'callees'} of {target} "
                      f"({100 * g['total'][target] / g['busy']:.1f}% of the thread)")
                for label, count in g['near'].most_common(top):
                    print(f"  {100 * count / g['total'][target]:5.1f}%  {label}")
            continue
        print(f"\n== {name}: inclusive (function and everything it calls), share of the time it is {'' if waiting else 'not '}waiting")
        for label, count in g['total'].most_common(top):
            print(f"  {100 * count / g['busy']:5.1f}%  {label}")
        print(f"== {name}: self")
        for label, count in g['self'].most_common(top):
            print(f"  {100 * count / g['busy']:5.1f}%  {label}")


if __name__ == '__main__':
    main()
