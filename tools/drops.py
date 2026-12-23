#!/usr/bin/env python3
"""drops.py <run directory>... [--window SECONDS] [--places N] [--skip LAPS] [--laps]

Reads SolarOptimizer.frames.csv of a run with SOLAROPT_TOUR (src/tour.rs), where every lap flies the same path.
For all laps together, or off against on for everything the run compared ([Bench] Compare): frame rate, 1% low, the
slowest window of each lap (median of the laps), its worst frame, and `lost`: how many milliseconds a lap takes
longer than if every frame took the usual time. --laps lists the laps, --places the slowest 10 m of the path with
the levels the log saw loading there."""
import collections, os, re, statistics, sys

args = sys.argv[1:]
def option(name, default):
    if name in args:
        i = args.index(name); value = float(args[i + 1]); del args[i:i + 2]; return value
    return default
WINDOW, PLACES, SKIP = option('--window', 0.5), int(option('--places', 0)), int(option('--skip', 1))
LAPS = '--laps' in args and not args.remove('--laps')

def slowest_window(rows):
    """The highest mean frame time over WINDOW seconds, and where it starts."""
    best, start, total = (0, 0), 0, 0.0
    for end, row in enumerate(rows):
        total += row[1]
        while total - rows[start][1] >= WINDOW * 1000:
            total -= rows[start][1]; start += 1
        if total >= WINDOW * 1000 * 0.9:
            best = max(best, (total / (end - start + 1), rows[start][3]))
    return best

for run in args:
    laps = collections.defaultdict(list)
    for line in open(os.path.join(run, 'SolarOptimizer.frames.csv')):
        f = line.rstrip('\n').split(',')
        if len(f) == 6 and f[0][:1].isdigit():
            laps[int(f[2])].append([float(f[0]), float(f[1]), int(f[2]), float(f[3]), int(f[4]), f[5]])
    print(os.path.basename(os.path.normpath(run)))
    laps = {n: r for n, r in sorted(laps.items()) if SKIP <= n < max(laps)}
    if not laps: print('  no whole laps'); continue
    usual = statistics.median(x[1] for r in laps.values() for x in r)
    groups = collections.defaultdict(list)
    for n, r in laps.items():
        ms = sorted(x[1] for x in r); slow, metres = slowest_window(r); state = collections.Counter(x[5] for x in r).most_common(1)[0][0]
        row = (sum(ms) / len(ms), ms[int(len(ms) * 0.99)], slow, ms[-1], sum(x - usual for x in ms if x > usual))
        groups[state].append(row)
        if LAPS: print(f'  lap {n}: {1000 / row[0]:5.1f} fps, 1% low {1000 / row[1]:5.1f}, slowest {WINDOW:g} s {1000 / slow if slow else 0:5.1f} fps at {metres:.0f} m, worst frame {ms[-1]:.0f} ms, lost {row[4]:.0f} ms, {state}')
    print(f'  usual frame {usual:.2f} ms')
    for state, rows in groups.items():
        m = [statistics.median(r[i] for r in rows) for i in range(5)]
        spread = (statistics.quantiles([r[2] for r in rows], n=4) if len(rows) > 3 else [m[2], m[2], m[2]])
        print(f'  {state:58s} {len(rows):2d} laps: {1000 / m[0]:5.1f} fps, 1% low {1000 / m[1]:5.1f}, slowest {WINDOW:g} s {1000 / m[2] if m[2] else 0:5.1f} fps '
              f'({1000 / spread[2] if spread[2] else 0:.0f}-{1000 / spread[0] if spread[0] else 0:.0f}), worst frame {m[3]:.0f} ms, lost {m[4]:.0f} ms')
    if PLACES:
        places, events = collections.defaultdict(list), collections.defaultdict(collections.Counter)
        for r in laps.values():
            by = collections.defaultdict(list)
            for x in r: by[int(x[3] // 10)].append(x[1])
            for k, v in by.items(): places[k].append(sum(v) / len(v))
        log = os.path.join(run, 'SolarOptimizer.log')
        for line in open(log, errors='replace') if os.path.exists(log) else []:
            m = re.match(r'tour: ([\d.]+) s, (\d+) m:(.*)', line)
            if m: events[int(m[2]) // 10].update(m[3].split())
        for k in sorted(places, key=lambda k: -sum(places[k]) / len(places[k]))[:PLACES]:
            v = places[k]
            print(f'    {k * 10:5d} m: {sum(v) / len(v):5.1f} ms ({min(v):.1f}-{max(v):.1f})  ' + ' '.join(e for e, _ in (events[k] + events[k - 1]).most_common(5)))
