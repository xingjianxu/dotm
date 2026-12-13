const fs = require('node:fs');
const { isAbsolute, join } = require('node:path');
const { execFileSync, spawnSync } = require('node:child_process');

const [expected, mode, staged] = process.argv.slice(1);
const home = process.env.HOME;
const manifest = mode === 'check' ? staged : join(home, '.config/dotm/js-toolchains.json');
if (process.getuid() === 0) throw new Error('dev/js requires a non-root user');
if (fs.readFileSync(manifest, 'utf8') !== expected) {
  throw new Error('JS toolchain manifest differs from the requested tools or npm settings');
}
const { tools, npm } = JSON.parse(expected);
if (mode === 'check') process.exit(0);

const env = { ...process.env, PATH: '/usr/bin:/bin' };
const prefix = execFileSync('/usr/bin/npm', ['prefix', '--global'], {
  env, encoding: 'utf8', timeout: 15000,
}).replace(/\n$/, '');
if (!isAbsolute(prefix)) throw new Error('npm prefix -g did not return an absolute path');

function probe(command) {
  const result = spawnSync(command, ['--version'], { env, encoding: 'utf8', timeout: 15000 });
  return result.status === 0 ? result.stdout.trim() : '';
}

function installed([name, version]) {
  const dir = join(prefix, 'lib/node_modules', name);
  try {
    const pkg = JSON.parse(fs.readFileSync(join(dir, 'package.json'), 'utf8'));
    if (pkg.name !== name || pkg.version !== version) return false;
    const bins = typeof pkg.bin === 'string' ? { [name]: pkg.bin } : pkg.bin;
    if (!bins || !Object.keys(bins).length) return false;
    for (const [bin, target] of Object.entries(bins)) {
      const link = join(prefix, 'bin', bin);
      fs.accessSync(link, fs.constants.X_OK);
      if (fs.realpathSync(link) !== fs.realpathSync(join(dir, target))) return false;
    }
    // An npm link can still point at a placeholder if a lifecycle script was skipped.
    const binary = { bun: 'bun', pnpm: 'pnpm', '@biomejs/biome': 'biome' }[name];
    if (!binary) return true;
    const output = probe(join(prefix, 'bin', binary));
    return output === version || output === 'Version: ' + version;
  } catch (error) {
    if (error.code === 'ENOENT') return false;
    throw error;
  }
}

const missing = Object.entries(tools).filter(entry => !installed(entry));
if (missing.length) {
  if (!(Number.parseInt(probe('/usr/bin/npm'), 10) >= 12)) {
    throw new Error('dev/js requires npm 12 or later for install script controls');
  }
  const spec = ([name, version]) => name + '@' + version;
  const scripts = missing.filter(([name]) => ['pnpm', 'bun'].includes(name)).map(spec);
  const args = [
    'install', '--global', '--no-audit', '--no-fund', '--engine-strict',
    '--include=optional', '--no-force', '--ignore-extension', '--no-dangerously-allow-all-scripts',
    scripts.length ? '--allow-scripts=' + scripts.join(',') : '--ignore-scripts',
    ...Object.entries(npm).map(([key, value]) => '--' + key + '=' + value),
    ...missing.map(spec),
  ];
  const result = spawnSync('/usr/bin/npm', args, { stdio: 'inherit', env });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error('npm global installation failed');
  for (const entry of Object.entries(tools)) {
    if (!installed(entry)) {
      throw new Error('incomplete global installation of ' + entry[0] + ', check npm ignore-scripts and bin-links');
    }
  }
}
