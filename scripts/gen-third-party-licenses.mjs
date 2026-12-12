// Собирает инвентарь лицензий сторонних компонентов.
//
// Отвечает на два вопроса:
//   1) что именно попадает в поставку (бинарь, интерфейс, ресурсы);
//   2) под какой лицензией это лежит.
//
// Источники:
//   * cargo tree     — состав собираемого бинаря (под целевую платформу);
//   * cargo metadata — лицензия каждого пакета;
//   * package-lock.json — граф npm-зависимостей.
//
// Что считается поставкой:
//   * Rust — обычные зависимости под x86_64-pc-windows-msvc из трёх
//     собираемых крейтов (ядро, посредник TWAIN, расширение оболочки);
//   * npm — замыкание зависимостей пакетов, которые импортирует src/:
//     ровно то, что попадает в собранный интерфейс. Инструменты сборки
//     (vite, esbuild, lightningcss) в поставку не идут и в списке поставки
//     не стоят.
//
// Скрипт не выходит в сеть: тексты лицензий лежат в каталоге licenses/ и
// только проверяются на наличие — их правят руками, потому что это
// канонические тексты, и менять их машине незачем.
//
// Запуск:  node scripts/gen-third-party-licenses.mjs [--check] [--strict]
//
//   --check   ничего не записывает: только печатает сводку и список
//             недостающих текстов лицензий;
//   --strict  ничего не записывает и проверяет: выходит с кодом 1, если
//             инвентарь устарел или для какой-то лицензии нет текста.
//             Этот режим зовёт проверка проекта.
//
// Язык комментариев и отчёта — русский: так принято в проекте.

import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, existsSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(root, 'licenses');
const checkOnly = process.argv.includes('--check');

// Три крейта собираются в поставку: ядро, помощник TWAIN и расширение
// оболочки. Их графы считаются отдельно — у каждого свой Cargo.lock.
const MANIFESTS = [
  { label: 'marinpdf', path: join('src-tauri', 'Cargo.toml') },
  { label: 'twain-worker', path: join('src-tauri', 'twain-worker', 'Cargo.toml') },
  { label: 'shellext', path: join('src-tauri', 'shellext', 'Cargo.toml') },
];

// Крейты самого проекта: их лицензия — наша, в инвентарь сторонних
// компонентов они не попадают.
const OWN_CRATES = new Set(['marinpdf', 'twain-worker', 'marinpdf-shellext']);

function runCargo(args) {
  return execFileSync('cargo', args, {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    windowsHide: true,
  });
}

function cargoMetadata(manifest) {
  const raw = runCargo([
    'metadata',
    '--offline',
    '--format-version',
    '1',
    '--manifest-path',
    join(root, manifest),
    '--locked',
  ]);
  return JSON.parse(raw);
}

// Состав бинаря: только обычные зависимости под целевую платформу.
// Dev- и build-зависимости в поставку не попадают.
function shippedTree(manifest) {
  const raw = runCargo([
    'tree',
    '--offline',
    '--manifest-path',
    join(root, manifest),
    '--target',
    'x86_64-pc-windows-msvc',
    '-e',
    'normal',
    '--prefix',
    'none',
  ]);
  const names = new Set();
  for (const line of raw.split('\n')) {
    const m = line.trim().match(/^(\S+)\s+v(\d[^\s]*)/);
    if (m) names.add(m[1]);
  }
  return names;
}

// --- npm ---------------------------------------------------------------------

// Что интерфейс импортирует: по этим именам считается замыкание.
// Именно импорт, а не весь package.json: сборщик (vite) и его помощники
// стоят в dependencies, но в собранный интерфейс не попадают.
function frontendImports() {
  const names = new Set();
  const srcDir = join(root, 'src');
  if (!existsSync(srcDir)) return names;
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
        continue;
      }
      if (!/\.(ts|tsx)$/.test(entry.name)) continue;
      const text = readFileSync(full, 'utf8');
      const re = /(?:from|import)\s*['"]([^'"]+)['"]/g;
      let m;
      while ((m = re.exec(text))) {
        const spec = m[1];
        if (spec.startsWith('.') || spec.startsWith('/')) continue;
        const parts = spec.split('/');
        names.add(spec.startsWith('@') ? parts.slice(0, 2).join('/') : parts[0]);
      }
    }
  };
  walk(srcDir);
  return names;
}

// Замыкание зависимостей: так в бандл интерфейса попадает ровно то, что
// работает в программе, а инструменты сборки остаются за кадром.
function npmShippedPaths(lock, rootNames) {
  const pkgs = lock.packages || {};
  const resolveDep = (fromPath, name) => {
    const parts = fromPath === '' ? [] : fromPath.split('/node_modules/');
    for (let i = parts.length; i >= 0; i--) {
      const base = parts.slice(0, i).join('/node_modules/');
      const candidate = (base ? base + '/node_modules/' : 'node_modules/') + name;
      if (pkgs[candidate]) return candidate;
    }
    return null;
  };
  const queue = [];
  for (const name of rootNames) {
    const p = resolveDep('', name);
    if (p) queue.push(p);
  }
  const seen = new Set();
  while (queue.length) {
    const path = queue.shift();
    if (seen.has(path)) continue;
    seen.add(path);
    const meta = pkgs[path] || {};
    const deps = Object.assign({}, meta.dependencies, meta.optionalDependencies);
    for (const name of Object.keys(deps)) {
      const p = resolveDep(path, name);
      if (p && !seen.has(p)) queue.push(p);
    }
  }
  return seen;
}

function npmPackages() {
  const lockPath = join(root, 'package-lock.json');
  if (!existsSync(lockPath)) return [];
  const lock = JSON.parse(readFileSync(lockPath, 'utf8'));
  const shipped = npmShippedPaths(lock, frontendImports());
  const out = [];
  for (const [path, meta] of Object.entries(lock.packages || {})) {
    if (!path) continue;
    const name = meta.name || path.split('node_modules/').pop();
    let license = meta.license || null;
    if (!license) {
      const pkgJson = join(root, path, 'package.json');
      if (existsSync(pkgJson)) {
        try {
          const parsed = JSON.parse(readFileSync(pkgJson, 'utf8'));
          license = parsed.license || null;
          if (!license && Array.isArray(parsed.licenses)) {
            license = parsed.licenses.map((l) => l.type).join(' OR ');
          }
        } catch {
          license = null;
        }
      }
    }
    out.push({ name, version: meta.version || '?', license: normalizeLicense(license), shipped: shipped.has(path) });
  }
  return out;
}

// --- Разбор SPDX-выражений ---------------------------------------------------

// Крейты пишут лицензии по-разному: «MIT OR Apache-2.0», «MIT/Apache-2.0»,
// «(MIT, Apache-2.0)». Для таблицы оставляем исходную строку, а для поиска
// текста разбираем на отдельные лицензии.
function licenseComponents(expression) {
  if (!expression) return [];
  return expression
    .replace(/[()]/g, ' ')
    .split(/\s*(?:,|\/|\s+OR\s+|\s+AND\s+)\s*/)
    .map((p) => p.trim())
    .filter(Boolean);
}

function normalizeLicense(expression) {
  if (!expression) return 'не указана';
  return expression.replace(/\s+/g, ' ').trim();
}

function slugFor(id) {
  return id.toLowerCase().replace(/[^a-z0-9.]+/g, '-').replace(/^-|-$/g, '');
}

// --- Сбор --------------------------------------------------------------------

const shipped = new Set();
const allRust = new Map();

for (const manifest of MANIFESTS) {
  if (!existsSync(join(root, manifest.path))) continue;
  const metadata = cargoMetadata(manifest.path);
  for (const p of metadata.packages) {
    if (OWN_CRATES.has(p.name)) continue;
    // Пакеты из реестра и свои (vendored) — оба имеют лицензию.
    if (p.source && !p.source.startsWith('registry+')) continue;
    allRust.set(p.name + ' ' + p.version, {
      name: p.name,
      version: p.version,
      license: normalizeLicense(p.license),
    });
  }
  for (const name of shippedTree(manifest.path)) shipped.add(name);
}

const rustShipped = [];
const rustOther = [];
for (const item of allRust.values()) {
  if (shipped.has(item.name)) rustShipped.push(item);
  else rustOther.push(item);
}

const npm = npmPackages();

const groups = new Map();
function add(list, kind) {
  for (const item of list) {
    const key = item.license + '|' + kind;
    if (!groups.has(key)) groups.set(key, { license: item.license, kind, items: [] });
    groups.get(key).items.push(item);
  }
}
add(rustShipped, 'Rust — в поставке');
add(rustOther, 'Rust — только разработка или другие платформы');
add(npm.filter((p) => p.shipped), 'npm — в поставке (интерфейс)');
add(npm.filter((p) => !p.shipped), 'npm — только сборка');

const byLicense = new Map();
for (const group of groups.values()) {
  if (!byLicense.has(group.license)) byLicense.set(group.license, []);
  byLicense.get(group.license).push(group);
}

// --- Тексты ------------------------------------------------------------------

// Тексты лицензий — канонические, их правят руками. Скрипт только проверяет,
// что для каждой упомянутой лицензии файл есть.
const needed = new Set();
for (const license of byLicense.keys()) {
  for (const part of licenseComponents(license)) needed.add(part);
}
const missing = [];
const present = [];
for (const id of needed) {
  const file = join(outDir, slugFor(id) + '.txt');
  if (existsSync(file)) present.push(id);
  else missing.push(id);
}

// --- Отчёт -------------------------------------------------------------------

const lines = [];
lines.push('# Лицензии сторонних компонентов');
lines.push('');
lines.push('Файл собирается автоматически: node scripts/gen-third-party-licenses.mjs');
lines.push('Правьте не его, а код и список зависимостей, потом запускайте скрипт снова.');
lines.push('');
lines.push('Тексты лицензий лежат рядом, в этом же каталоге.');
lines.push('');
lines.push('| Лицензия | Компонентов | Текст |');
lines.push('|---|---|---|');
const sorted = [...byLicense.entries()].sort((a, b) => a[0].localeCompare(b[0]));
for (const [license, list] of sorted) {
  const count = list.reduce((sum, g) => sum + g.items.length, 0);
  const links = licenseComponents(license)
    .map((p) => slugFor(p))
    .filter((slug, i, arr) => arr.indexOf(slug) === i)
    .filter((slug) => existsSync(join(outDir, slug + '.txt')))
    .map((slug) => '[' + slug + '.txt](' + slug + '.txt)');
  lines.push('| ' + license + ' | ' + count + ' | ' + (links.length ? links.join(', ') : '—') + ' |');
}
lines.push('');

for (const [license, list] of sorted) {
  lines.push('## ' + license);
  lines.push('');
  for (const group of list) {
    lines.push('### ' + group.kind);
    lines.push('');
    const names = group.items.map((i) => i.name + ' ' + i.version).sort((a, b) => a.localeCompare(b));
    lines.push(names.join(', '));
    lines.push('');
  }
}

const md = lines.join('\n');

console.log('Rust в поставке: ' + rustShipped.length + ', прочие: ' + rustOther.length + ', npm в поставке: ' + npm.filter((p) => p.shipped).length + ', npm сборка: ' + npm.filter((p) => !p.shipped).length);
console.log('Разных лицензий: ' + byLicense.size);
console.log('Текстов на месте: ' + present.length + ', недостающих: ' + missing.length);
if (missing.length) console.log('Недостающие: ' + missing.join(', '));

if (checkOnly) {
  console.log('---');
  console.log(md);
  process.exit(0);
}

// Строгий режим: ничего не пишем, только говорим, что чинить. Проверяет
// две вещи: инвентарь совпадает с текущим графом зависимостей и для каждой
// лицензии есть текст.
if (process.argv.includes('--strict')) {
  const problems = [];
  if (missing.length) problems.push('нет текста лицензии: ' + missing.join(', '));
  const inventoryPath = join(outDir, 'THIRD_PARTY_LICENSES.md');
  if (!existsSync(inventoryPath)) {
    problems.push('нет файла licenses/THIRD_PARTY_LICENSES.md');
  // Сравнение без учёта переводов строк: git с autocrlf=true выдаёт
  // файл с CRLF, а генератор пишет LF, и байт-в-байт свежая
  // выкатка давала ложный «инвентарь устарел».
  } else if (readFileSync(inventoryPath, 'utf8').replace(/\r\n/g, '\n') !== md.replace(/\r\n/g, '\n')) {
    problems.push('инвентарь устарел: запустите node scripts/gen-third-party-licenses.mjs');
  }
  if (problems.length) {
    console.error('ПРОВАЛ: ' + problems.join('; '));
    process.exit(1);
  }
  console.log('Инвентарь лицензий в порядке.');
  process.exit(0);
}

writeFileSync(join(outDir, 'THIRD_PARTY_LICENSES.md'), md, 'utf8');
console.log('Записано: licenses/THIRD_PARTY_LICENSES.md');
