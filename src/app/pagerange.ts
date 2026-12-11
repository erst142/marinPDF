/**
 * Разбор диапазона страниц `1-3,7` в список номеров — тем же способом, что и
 * ядро (`util::parse_page_ranges`).
 *
 * Пустая строка — весь документ. Кусок без числа после тире (`8-`) — до конца
 * документа, без числа до тире (`-5`) — с первой страницы. Слова `odd`,
 * `even` и `last` — нечётные, чётные и последняя страница. Номера за
 * пределами документа молча отбрасываются — так же, как в ядре.
 */
export function expandRange(spec: string, total: number): number[] {
  const clean = spec.trim();
  if (!clean) return Array.from({ length: total }, (_, index) => index + 1);

  const pages = new Set<number>();
  for (const part of clean.split(',')) {
    const piece = part.trim().toLowerCase();
    if (!piece) continue;
    if (piece === 'last') {
      pages.add(total);
      continue;
    }
    if (piece === 'odd' || piece === 'even') {
      const wanted = piece === 'odd' ? 1 : 0;
      for (let page = 1; page <= total; page += 1) {
        if (page % 2 === wanted) pages.add(page);
      }
      continue;
    }
    const dash = piece.indexOf('-');
    if (dash >= 0) {
      const from = Number(piece.slice(0, dash)) || 1;
      const to = Number(piece.slice(dash + 1)) || total;
      for (let page = Math.max(1, from); page <= Math.min(total, to); page += 1) {
        pages.add(page);
      }
      continue;
    }
    const single = Number(piece);
    if (Number.isFinite(single) && single >= 1 && single <= total) pages.add(single);
  }
  return [...pages].sort((a, b) => a - b);
}
