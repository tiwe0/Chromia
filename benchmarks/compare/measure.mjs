// What a program and all processes that it started cost.
//
// Memory is what would become free if the program ended. Chrome's processes
// share a lot of memory, and adding up their resident sizes (RSS) would count
// it once for each of them.

import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import os from 'node:os';

const run = (program, ...args) => execFileSync(program, args, { encoding: 'utf8', maxBuffer: 1 << 28 });

/// `[pid, parent, CPU seconds]` of every process.
function processes() {
  return run('ps', '-axo', 'pid=,ppid=,time=')
    .trim()
    .split('\n')
    .map((line) => {
      const [pid, parent, time] = line.trim().split(/\s+/);
      const [days, clock] = time.includes('-') ? time.split('-') : [0, time];
      const seconds = clock.split(':').reduce((sum, part) => sum * 60 + Number(part), 0);
      return [Number(pid), Number(parent), Number(days) * 86400 + seconds];
    });
}

/// The rows of `processes` for `root` and everything below it.
function family(root) {
  const all = processes();
  const members = new Set([root]);
  for (let size = 0; size !== members.size; ) {
    size = members.size;
    for (const [pid, parent] of all) if (members.has(parent)) members.add(pid);
  }
  return all.filter(([pid]) => members.has(pid));
}

/// What `look` finds for `root` and everything below it. A process can end
/// before `look` comes to it, so this may take more than one try.
function measured(root, look) {
  for (let tries = 1; ; tries++) {
    try {
      return look(family(root));
    } catch (error) {
      if (tries === 5) throw error;
    }
  }
}

/// CPU seconds that the processes have used so far. On Linux this includes those
/// that have ended, as far as their parent has noticed.
export function cpuSeconds(root) {
  const sum = (values) => values.reduce((a, b) => a + b, 0);
  if (os.platform() !== 'linux') return measured(root, (rows) => sum(rows.map(([, , seconds]) => seconds)));
  // `ps` rounds to whole seconds on Linux.
  const ticks = Number(run('getconf', 'CLK_TCK'));
  return measured(root, (rows) =>
    sum(
      rows.map(([pid]) => {
        // The name of a program may have brackets too. Behind it come the state
        // and, from the twelfth on, `utime`, `stime`, `cutime` and `cstime`, see proc(5).
        const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
        const fields = stat.slice(stat.lastIndexOf(') ') + 2).split(' ');
        return sum(fields.slice(11, 15).map(Number)) / ticks;
      }),
    ),
  );
}

/// Bytes: the physical footprint on macOS, the proportional set size on Linux.
export function memory(root) {
  if (os.platform() === 'linux') {
    return measured(root, (rows) =>
      rows.reduce((sum, [pid]) => {
        const kilobytes = /^Pss:\s+(\d+) kB/m.exec(readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8'));
        return sum + Number(kilobytes[1]) * 1024;
      }, 0),
    );
  }
  return measured(root, (rows) => {
    const report = run('footprint', '-f', 'bytes', ...rows.flatMap(([pid]) => ['-p', String(pid)]));
    const total = /^Summary Footprint: (\d+) B/m.exec(report) ?? /Footprint: (\d+) B/.exec(report);
    return Number(total[1]);
  });
}

export const processCount = (root) => family(root).length;

export function machine() {
  return {
    cpu: os.cpus()[0].model,
    cores: os.cpus().length,
    memory_gb: Math.round(os.totalmem() / 2 ** 30),
    system: os.platform() === 'darwin' ? `macOS ${run('sw_vers', '-productVersion').trim()}` : `Linux ${os.release()}`,
  };
}
