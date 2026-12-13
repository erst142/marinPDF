/**
 * Инструменты вкладки «Защита»: шифрование, снятие защиты, скрытие данных,
 * шредер метаданных и прямая передача.
 */

import clsx from 'clsx';
import {
  Copy,
  Eraser,
  KeyRound,
  LockOpen,
  Plus,
  Radio,
  Send,
  ShieldAlert,
  ShieldCheck,
  Unlock,
  X,
} from 'lucide-react';
import { useEffect, useState } from 'react';

import * as api from '../../api/client';
import type {
  EncryptionAlgorithm,
  OpOutcome,
  PiiPreset,
  PresetInfo,
  PrivacyAudit,
  RedactMode,
  OffPageHit,
  RedactReport,
  RedactScan,
  RedactionHit,
  SendTicket,
  ShredderReport,
  TransferProgress,
  TransferResult,
} from '../../api/types';
import { useStore } from '../../app/store';
import { useView } from '../../app/view';
import { useLang } from '../../lang/react';
import {
  Badge,
  Button,
  Callout,
  Checkbox,
  DataRow,
  EmptyState,
  Field,
  IconButton,
  NumberInput,
  PageRangeInput,
  ProgressBar,
  Section,
  Segmented,
  TextArea,
  TextInput,
  formatBytes,
} from '../ui';
import { OutcomeSummary, RevealButton, ToolPanel, actionKey, baseName, sourceOf, useOperation } from './common';

interface ToolProps {
  onClose: () => void;
}

// ---------------------------------------------------------------------------
// Шифрование
// ---------------------------------------------------------------------------

export function ProtectTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<OpOutcome>();
  const [userPassword, setUserPassword] = useState('');
  const [ownerPassword, setOwnerPassword] = useState('');
  const [algorithm, setAlgorithm] = useState<EncryptionAlgorithm>('aes256');
  const [permissions, setPermissions] = useState({
    allowPrint: true,
    allowHighQualityPrint: true,
    allowCopy: true,
    allowModify: false,
    allowAnnotate: true,
    allowFillForms: true,
    allowAssemble: false,
  });

  if (!active) return null;

  const toggle = (key: keyof typeof permissions) => (value: boolean) =>
    setPermissions((current) => ({ ...current, [key]: value }));

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'защищено', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const outcome = await operation.run(() =>
      api.protectDocument(
        sourceOf(active),
        { userPassword, ownerPassword, algorithm, permissions },
        output,
      ),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.protect.protectedTitle'),
        detail: t('tools.protect.protectedDetail'),
        outputs: outcome.outputs,
      });
    }
  };

  const ready = userPassword.length > 0 || ownerPassword.length > 0;

  return (
    <ToolPanel
      title="tools.protect.title"
      description="tools.protect.description"
      icon={<KeyRound className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('protect')}
      disabled={!ready}
    >
      <div className="space-y-5">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Field
          label={t('tools.protect.openPassword')}
          hint={t('tools.protect.openPasswordHint')}
        >
          <TextInput value={userPassword} onChange={setUserPassword} type="password" />
        </Field>

        <Field
          label={t('tools.protect.ownerPassword')}
          hint={t('tools.protect.ownerPasswordHint')}
        >
          <TextInput value={ownerPassword} onChange={setOwnerPassword} type="password" />
        </Field>

        <Section title={t('tools.protect.algorithmSection')}>
          <Segmented
            value={algorithm}
            onChange={setAlgorithm}
            options={[
              { value: 'aes256', label: 'AES-256' },
              { value: 'aes128', label: 'AES-128' },
              { value: 'rc4-legacy', label: t('tools.protect.rc4Legacy') },
            ]}
          />
          {algorithm === 'rc4-legacy' && (
            <Callout kind="warning">
              {t('tools.protect.rc4Warning')}
            </Callout>
          )}
        </Section>

        <Section title={t('tools.protect.permissionsSection')}>
          <div className="space-y-2">
            <Checkbox
              checked={permissions.allowPrint}
              onChange={toggle('allowPrint')}
              label={t('tools.protect.allowPrint')}
            />
            <Checkbox
              checked={permissions.allowHighQualityPrint}
              onChange={toggle('allowHighQualityPrint')}
              label={t('tools.protect.allowHighQualityPrint')}
              disabled={!permissions.allowPrint}
            />
            <Checkbox
              checked={permissions.allowCopy}
              onChange={toggle('allowCopy')}
              label={t('tools.protect.allowCopy')}
            />
            <Checkbox
              checked={permissions.allowModify}
              onChange={toggle('allowModify')}
              label={t('tools.protect.allowModify')}
            />
            <Checkbox
              checked={permissions.allowAnnotate}
              onChange={toggle('allowAnnotate')}
              label={t('tools.protect.allowAnnotate')}
            />
            <Checkbox
              checked={permissions.allowFillForms}
              onChange={toggle('allowFillForms')}
              label={t('tools.protect.allowFillForms')}
            />
            <Checkbox
              checked={permissions.allowAssemble}
              onChange={toggle('allowAssemble')}
              label={t('tools.protect.allowAssemble')}
            />
          </div>
        </Section>

        <Callout kind="warning">
          {t('tools.protect.permissionsWarning')}
        </Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Снятие защиты
// ---------------------------------------------------------------------------

export function UnlockTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<OpOutcome>();
  // Снятие ограничений — отдельная операция со своим состоянием: у неё другой
  // результат и она может работать там, где полная разблокировка невозможна.
  const restrictions = useOperation<OpOutcome>();
  const [password, setPassword] = useState('');
  const [info, setInfo] = useState<Awaited<ReturnType<typeof api.inspectProtection>> | null>(null);

  useEffect(() => {
    if (active) {
      api
        .inspectProtection(sourceOf(active))
        .then(setInfo)
        .catch(() => setInfo(null));
    }
  }, [active]);

  if (!active) return null;

  const run = async () => {
    const output = await api.pickSavePath(
      await api.suggestOutput(active.path, 'без-защиты', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;

    const outcome = await operation.run(() =>
      api.unlockDocument(
        { path: active.path, pages: null, password: password || active.password || null },
        output,
      ),
    );
    if (outcome) {
      notify({ kind: 'success', title: t('tools.protect.unlockedTitle'), outputs: outcome.outputs });
    }
  };

  const runRestrictions = async () => {
    const output = await api.pickSavePath(
      await api.suggestOutput(active.path, 'без-ограничений', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;

    const outcome = await restrictions.run(() =>
      api.removeRestrictions(
        { path: active.path, pages: null, password: password || active.password || null },
        output,
      ),
    );
    if (outcome) {
      notify({ kind: 'success', title: t('tools.protect.restrictionsRemovedTitle'), outputs: outcome.outputs });
    }
  };

  return (
    <ToolPanel
      title="tools.protect.unlock.title"
      description="tools.protect.unlock.description"
      icon={<Unlock className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('unlock')}
      // Снятие ограничений — второй путь к тому же результату, поэтому он
      // уехал в подвал: в теле панели осталась только его объяснение.
      footerExtra={
        info?.encrypted ? (
          <Button
            variant="secondary"
            icon={<LockOpen className="h-3.5 w-3.5" />}
            onClick={runRestrictions}
            loading={restrictions.running}
            disabled={operation.running || (info.needsPassword && !password && !active.password)}
          >
            {t('tools.protect.removeRestrictionsOnly')}
          </Button>
        ) : undefined
      }
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}
        {restrictions.result && <OutcomeSummary outcome={restrictions.result} />}
        {/* Ошибка второй операции: у панели одно поле ошибки, и оно занято
            главным действием. */}
        {restrictions.error && (
          <Callout kind="danger" title={t('tools.protect.failedTitle')}>
            {restrictions.error}
          </Callout>
        )}

        {info && (
          <div className="rounded-xl border border-line bg-base p-4">
            <DataRow label={t('tools.protect.encrypted')} value={info.encrypted ? t('tools.protect.yes') : t('tools.protect.no')} />
            {info.encrypted && (
              <>
                <DataRow label={t('tools.protect.algorithm')} value={info.algorithm ?? t('tools.protect.unknownAlgorithm')} />
                <DataRow
                  label={t('tools.protect.keyLength')}
                  value={info.keyBits ? t('tools.protect.keyBits', { bits: info.keyBits }) : '—'}
                />
                <DataRow
                  label={t('tools.protect.needsOpenPassword')}
                  value={info.needsPassword ? t('tools.protect.yes') : t('tools.protect.restrictionsOnly')}
                />
              </>
            )}
          </div>
        )}

        {info?.needsPassword && (
          <Field label={t('tools.protect.password')}>
            <TextInput value={password} onChange={setPassword} type="password" />
          </Field>
        )}

        {info?.encrypted && (
          <Section title={t('tools.protect.restrictionsSection')}>
            <p className="text-xs leading-relaxed text-secondary">
              {t('tools.protect.restrictionsNote')}
            </p>
          </Section>
        )}

        <Callout kind="warning">
          {t('tools.protect.unlockWarning')}
        </Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Скрыть данные
// ---------------------------------------------------------------------------

export function RedactTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { active, notify, reload } = useStore();
  const scan = useOperation<RedactScan>();
  const apply = useOperation<RedactReport>();
  const { setRedactionHits } = useView();
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  // Что искать по умолчанию.
  //
  // Набор прежний был русским и коротким: в документе на русском находилось
  // сразу, а в документе на другом языке — ничего, и человек решал, что
  // инструмент сломан. Теперь здесь всё, что ищется надёжно: адрес, телефон,
  // карта, номера с контрольной цифрой и имя латиницей рядом со своим адресом.
  // Дата рождения и IP-адрес в набор не входят: они попадают на любую цифру
  // с точками, и находок было бы больше, чем данных.
  const [selected, setSelected] = useState<Set<PiiPreset>>(
    new Set([
      'snils',
      'passport-ru',
      'inn',
      'email',
      'phone',
      'bank-card',
      'full-name-ru',
      'full-name-lat',
    ]),
  );
  const [literals, setLiterals] = useState('');
  const [patterns, setPatterns] = useState('');
  const [mode, setMode] = useState<RedactMode>('remove-objects');
  const [rasterDpi, setRasterDpi] = useState(200);
  const [padding, setPadding] = useState(1);
  const [range, setRange] = useState('');

  useEffect(() => {
    api.piiPresets().then(setPresets).catch(() => setPresets([]));
  }, []);

  // Панель закрыли — находки с листа уходят: они относятся к этому документу
  // и к этому предпросмотру, а не к просмотрщику навсегда.
  useEffect(() => () => setRedactionHits([]), [setRedactionHits]);

  // Сменился документ — находки прежнего к нему отношения не имеют: на
  // другом листе они встали бы чужими рамками.
  useEffect(() => {
    setRedactionHits([]);
  }, [active?.id, setRedactionHits]);

  if (!active?.info) return null;

  const buildOptions = () => ({
    presets: [...selected],
    literals: literals.split('\n').map((s) => s.trim()).filter(Boolean),
    patterns: patterns.split('\n').map((s) => s.trim()).filter(Boolean),
    pages: range || null,
    mode,
    rasterDpi,
    padding,
  });

  const nothingSelected =
    selected.size === 0 && !literals.trim() && !patterns.trim();

  const doScan = async () => {
    const found = await scan.run(() => api.scanSensitive(sourceOf(active), buildOptions()));
    // Находки показываются на листе: человек должен видеть, что именно
    // исчезнет, — до того, как это произойдёт.
    setRedactionHits(found?.hits ?? []);
    if (found) {
      const total = found.hits.length + found.elsewhere.length;
      notify({
        kind: total ? 'success' : 'error',
        title: total ? t('tools.protect.foundTitle', { count: total }) : t('tools.protect.nothingFound'),
        detail: found.elsewhere.length ? t('tools.protect.outsidePage', { count: found.elsewhere.length }) : undefined,
      });
    }
  };

  const doApply = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'анонимно', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const report = await apply.run(() =>
      api.redactDocument(sourceOf(active), buildOptions(), output),
    );
    if (report) {
      // Слова, уцелевшие в другой форме, — повод не радоваться молча.
      // Отдельного вида «предупреждение» у уведомления нет: берём «info».
      const leftovers = report.carryover.length;
      notify({
        kind: leftovers ? 'info' : 'success',
        title: leftovers ? t('tools.protect.removedWithLeftovers') : t('tools.protect.dataRemoved'),
        detail:
          t('tools.protect.detail.removed', { count: report.objectsRemoved }) +
          ', ' + t('tools.protect.detail.rewritten', { count: report.objectsRewritten }) +
          (report.objectsPatched > 0 ? ', ' + t('tools.protect.detail.patched', { count: report.objectsPatched }) : '') +
          (report.annotationsRemoved > 0 ? ', ' + t('tools.protect.detail.annotations', { count: report.annotationsRemoved }) : '') +
          (report.fieldsRemoved > 0 ? ', ' + t('tools.protect.detail.fields', { count: report.fieldsRemoved }) : '') +
          (report.elsewhere.length > 0 ? ', ' + t('tools.protect.detail.elsewhere', { count: report.elsewhere.length }) : ''),
        outputs: report.outcome.outputs,
      });
      // Файл переписан: находки больше ни к чему не относятся.
      setRedactionHits([]);
      await reload(active.id);
    }
  };

  // `Object.groupBy` возвращает частичный словарь: группа в нём может и не
  // быть. Здесь группа есть всегда — попадание в неё и создаёт её, — поэтому
  // пустые списки невозможны, и `Object.fromEntries` собирает словарь без
  // дыр.
  const grouped: Record<string, RedactionHit[]> = Object.fromEntries(
    Object.entries(Object.groupBy(scan.result?.hits ?? [], (hit) => hit.source)).map(
      ([source, hits]) => [source, hits ?? []] as const,
    ),
  );

  return (
    <ToolPanel
      wide
      title="tools.protect.redact.title"
      description="tools.protect.redact.description"
      icon={<Eraser className="h-3.5 w-3.5" />}
      operation={apply}
      onRun={doApply}
      onClose={onClose}
      runLabel={actionKey('redact')}
      disabled={nothingSelected}
      // «Найти» — предварительный просмотр того, что попадёт под удаление,
      // поэтому оно в подвале рядом с главным действием, а не в теле панели.
      footerExtra={
        <Button loading={scan.running} disabled={nothingSelected} onClick={doScan}>
          {t('tools.protect.find')}
        </Button>
      }
    >
      <div className="space-y-5">
        {apply.result && (
          <div className="space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">{t('tools.protect.dataRemovedTitle')}</p>
            <DataRow label={t('tools.protect.matchesClosed')} value={apply.result.hits.length} />
            <DataRow label={t('tools.protect.objectsRemoved')} value={apply.result.objectsRemoved} />
            <DataRow label={t('tools.protect.objectsRewritten')} value={apply.result.objectsRewritten} />
            {apply.result.objectsPatched > 0 && (
              <DataRow
                label={t('tools.protect.patchedRow')}
                value={apply.result.objectsPatched}
              />
            )}
            {apply.result.pagesRasterized > 0 && (
              <DataRow label={t('tools.protect.pagesRasterized')} value={apply.result.pagesRasterized} />
            )}
            {apply.result.annotationsRemoved > 0 && (
              <DataRow label={t('tools.protect.annotationsRemovedRow')} value={apply.result.annotationsRemoved} />
            )}
            {apply.result.fieldsRemoved > 0 && (
              <DataRow label={t('tools.protect.fieldsRemovedRow')} value={apply.result.fieldsRemoved} />
            )}
            {apply.result.elsewhere.length > 0 && (
              <>
                <DataRow label={t('tools.protect.removedOutside')} value={apply.result.elsewhere.length} />
                <OffPageList hits={apply.result.elsewhere} />
              </>
            )}
            {apply.result.carryover.length > 0 && (
              <Callout kind="warning" title={t('tools.protect.checkResultTitle')}>
                {t('tools.protect.checkResultBody', {
                  list: apply.result.carryover
                    .map((hit) => t('tools.protect.carryoverItem', { word: hit.word, page: hit.page }))
                    .join(', '),
                })}
              </Callout>
            )}
            <RevealButton path={apply.result.outcome.outputs[0]} />
          </div>
        )}

        {/* Поиск и удаление — две разные операции, и ошибка поиска своя: поле
            ошибки панели занято главным действием. */}
        {scan.error && (
          <Callout kind="danger" title={t('tools.protect.scanFailedTitle')}>
            {scan.error}
          </Callout>
        )}

        <Section title={t('tools.protect.whatToFind')}>
          <div className="grid grid-cols-2 gap-2">
            {presets.map((preset) => (
              <button
                key={preset.id}
                type="button"
                onClick={() =>
                  setSelected((current) => {
                    const next = new Set(current);
                    if (next.has(preset.id)) next.delete(preset.id);
                    else next.add(preset.id);
                    return next;
                  })
                }
                className={clsx(
                  'rounded-lg border px-3 py-2 text-left text-xs transition-colors',
                  selected.has(preset.id)
                    ? 'border-warning-line bg-warning-soft text-warning-fg'
                    : 'border-line bg-base text-secondary hover:border-line-mid',
                )}
                title={preset.pattern}
              >
                {preset.label}
              </button>
            ))}
          </div>
        </Section>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.protect.exactText')} hint={t('tools.protect.exactTextHint')}>
            <TextArea
              value={literals}
              onChange={setLiterals}
              rows={4}
              placeholder={'Иванов Иван\nООО «Ромашка»' /* lang-allow: пример в поле */}
            />
          </Field>
          <Field label={t('tools.protect.customPatterns')} hint={t('tools.protect.customPatternsHint')}>
            <TextArea
              value={patterns}
              onChange={setPatterns}
              rows={4}
              placeholder={'\\bДОГ-\\d{4}\\b' /* lang-allow: пример регулярного выражения */}
              monospace
            />
          </Field>
        </div>

        <Section title={t('tools.protect.removalModeSection')}>
          <Segmented
            value={mode}
            onChange={setMode}
            options={[
              { value: 'remove-objects', label: t('tools.protect.mode.spot') },
              { value: 'rasterize', label: t('tools.protect.mode.raster') },
            ]}
          />
          <p className="text-[11px] leading-relaxed text-muted">
            {mode === 'remove-objects'
              ? t('tools.protect.modeSpotText')
              : t('tools.protect.modeRasterText')}
          </p>
        </Section>

        <div className="grid grid-cols-2 gap-3">
          {mode === 'rasterize' && (
            <Field label={t('tools.protect.resolution')}>
              <NumberInput
                value={rasterDpi}
                onChange={setRasterDpi}
                min={72}
                max={600}
                step={50}
                suffix="dpi"
              />
            </Field>
          )}
          <Field label={t('tools.protect.padding')}>
            <NumberInput value={padding} onChange={setPadding} min={0} max={20} suffix={t('tools.edit.unit.pt')} />
          </Field>
        </div>

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />

        {scan.result && scan.result.hits.length > 0 && (
          <Section title={t('tools.protect.foundOnPages', { count: scan.result.hits.length })}>
            <div className="max-h-64 space-y-3 overflow-y-auto rounded-lg border border-line p-3">
              {Object.entries(grouped).map(([source, hits]) => (
                <div key={source}>
                  <p className="mb-1 text-[11px] font-semibold text-secondary">
                    {source} <Badge tone="amber">{hits.length}</Badge>
                  </p>
                  <ul className="space-y-0.5">
                    {hits.slice(0, 20).map((hit, index) => (
                      <li key={index} className="flex items-center gap-2 text-[11px]">
                        <span className="w-10 shrink-0 tabular-nums text-faint">
                          {t('tools.protect.pageShort', { page: hit.page })}
                        </span>
                        <span className="truncate font-mono text-secondary">{hit.preview}</span>
                      </li>
                    ))}
                    {hits.length > 20 && (
                      <li className="text-[11px] text-faint">{t('tools.common.andMore', { count: hits.length - 20 })}</li>
                    )}
                  </ul>
                </div>
              ))}
            </div>
          </Section>
        )}

        {scan.result && scan.result.elsewhere.length > 0 && (
          <Section title={t('tools.protect.outsidePageTitle', { count: scan.result.elsewhere.length })}>
            <div className="max-h-64 overflow-y-auto rounded-lg border border-line p-3">
              <OffPageList hits={scan.result.elsewhere} />
            </div>
          </Section>
        )}
      </div>
    </ToolPanel>
  );
}

/**
 * Находки вне листа: где нашлось, что совпало и что с ним будет. Совпавший
 * кусок заменяется на «[скрыто]», а ссылка, примечание и вложение снимаются
 * целиком — это и подписано справа.
 */
function OffPageList({ hits }: { hits: OffPageHit[] }) {
  const { t } = useLang();
  return (
    <ul className="space-y-0.5">
      {hits.slice(0, 40).map((hit, index) => (
        <li key={index} className="flex items-center gap-2 text-[11px]">
          <span className="w-44 shrink-0 truncate text-muted" title={hit.source}>
            {hit.place}
            {hit.page !== null ? t('tools.protect.pageComma', { page: hit.page }) : ''}
          </span>
          <span className="min-w-0 flex-1 truncate font-mono text-secondary">{hit.preview}</span>
          <span className="shrink-0 text-faint">{hit.removed ? t('tools.protect.removed') : t('tools.protect.hidden')}</span>
        </li>
      ))}
      {hits.length > 40 && (
        <li className="text-[11px] text-faint">{t('tools.common.andMore', { count: hits.length - 40 })}</li>
      )}
    </ul>
  );
}

// ---------------------------------------------------------------------------
// Шредер метаданных
// ---------------------------------------------------------------------------

export function ShredderTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { active, notify, reload } = useStore();
  const operation = useOperation<ShredderReport>();
  const [audit, setAudit] = useState<PrivacyAudit | null>(null);
  const [options, setOptions] = useState({
    clearDocumentInfo: true,
    clearXmp: true,
    clearPieceInfo: true,
    clearAttachments: true,
    clearHiddenData: true,
    clearAnnotationAuthors: true,
    removeAnnotations: false,
    clearImageExif: true,
    randomizeFileId: true,
    clearStructureTree: false,
    clearOutlines: false,
  });

  useEffect(() => {
    if (active) {
      api
        .privacyAudit(sourceOf(active))
        .then(setAudit)
        .catch(() => setAudit(null));
    }
  }, [active]);

  if (!active) return null;

  const toggle = (key: keyof typeof options) => (value: boolean) =>
    setOptions((current) => ({ ...current, [key]: value }));

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'очищено', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const report = await operation.run(() => api.shredMetadata(sourceOf(active), options, output));
    if (report) {
      notify({
        kind: 'success',
        title: t('tools.protect.metadataRemovedTitle'),
        detail: t('tools.protect.metadataRemovedDetail', { count: report.removed.length }),
        outputs: report.outcome.outputs,
      });
      await reload(active.id);
    }
  };

  return (
    <ToolPanel
      title="tools.protect.shredder.title"
      description="tools.protect.shredder.description"
      icon={<ShieldCheck className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('shredder')}
    >
      <div className="space-y-5">
        {operation.result && (
          <div className="space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">{t('tools.protect.clearedTitle')}</p>
            <ul className="space-y-1 text-[11px] leading-relaxed text-success-fg">
              {operation.result.removed.map((item, index) => (
                <li key={index}>• {item}</li>
              ))}
            </ul>
            <RevealButton path={operation.result.outcome.outputs[0]} />
          </div>
        )}

        {audit && (
          <Section title={t('tools.protect.currentFileSection')}>
            <div className="rounded-xl border border-line bg-base p-3">
              {audit.documentInfo.length > 0 ? (
                audit.documentInfo.map(([key, value]) => (
                  <DataRow key={key} label={key} value={value} />
                ))
              ) : (
                <p className="text-[11px] text-muted">{t('tools.protect.docInfoEmpty')}</p>
              )}
              {audit.hasXmp && <DataRow label={t('tools.protect.xmpMeta')} value={t('tools.protect.hasValue')} />}
              {audit.hasPieceInfo && <DataRow label={t('tools.protect.pieceInfo')} value={t('tools.protect.hasValue')} />}
              {audit.hasAttachments && <DataRow label={t('tools.protect.attachments')} value={t('tools.protect.hasValue')} />}
              {audit.hasOpenAction && <DataRow label={t('tools.protect.openAction')} value={t('tools.protect.hasValue')} />}
              {audit.annotationsWithAuthor > 0 && (
                <DataRow label={t('tools.protect.annotationsWithAuthor')} value={audit.annotationsWithAuthor} />
              )}
              {audit.imagesWithExif > 0 && (
                <DataRow label={t('tools.protect.imagesWithExif')} value={audit.imagesWithExif} />
              )}
            </div>
          </Section>
        )}

        <Section title={t('tools.protect.whatToRemove')}>
          <div className="space-y-2">
            <Checkbox
              checked={options.clearDocumentInfo}
              onChange={toggle('clearDocumentInfo')}
              label={t('tools.protect.clearDocInfo')}
              hint={t('tools.protect.clearDocInfoHint')}
            />
            <Checkbox
              checked={options.clearXmp}
              onChange={toggle('clearXmp')}
              label={t('tools.protect.xmpMeta')}
              hint={t('tools.protect.xmpMetaHint')}
            />
            <Checkbox
              checked={options.clearPieceInfo}
              onChange={toggle('clearPieceInfo')}
              label={t('tools.protect.pieceInfoLabel')}
              hint={t('tools.protect.pieceInfoHint')}
            />
            <Checkbox
              checked={options.clearAttachments}
              onChange={toggle('clearAttachments')}
              label={t('tools.protect.attachmentsLabel')}
            />
            <Checkbox
              checked={options.clearHiddenData}
              onChange={toggle('clearHiddenData')}
              label={t('tools.protect.hiddenDataLabel')}
              hint={t('tools.protect.hiddenDataHint')}
            />
            <Checkbox
              checked={options.clearAnnotationAuthors}
              onChange={toggle('clearAnnotationAuthors')}
              label={t('tools.protect.annotationAuthorsLabel')}
              hint={t('tools.protect.annotationAuthorsHint')}
            />
            <Checkbox
              checked={options.removeAnnotations}
              onChange={toggle('removeAnnotations')}
              label={t('tools.protect.removeAnnotationsLabel')}
              hint={t('tools.protect.removeAnnotationsHint')}
            />
            <Checkbox
              checked={options.clearOutlines}
              onChange={toggle('clearOutlines')}
              label={t('tools.protect.outlinesLabel')}
              hint={t('tools.protect.outlinesHint')}
            />
            <Checkbox
              checked={options.clearImageExif}
              onChange={toggle('clearImageExif')}
              label={t('tools.protect.exifLabel')}
              hint={t('tools.protect.exifHint')}
            />
            <Checkbox
              checked={options.randomizeFileId}
              onChange={toggle('randomizeFileId')}
              label={t('tools.protect.fileIdLabel')}
              hint={t('tools.protect.fileIdHint')}
            />
            <Checkbox
              checked={options.clearStructureTree}
              onChange={toggle('clearStructureTree')}
              label={t('tools.protect.structureTreeLabel')}
              hint={t('tools.protect.structureTreeHint')}
            />
          </div>
        </Section>

        <Callout>
          {t('tools.protect.shredderNote')}
        </Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Прямая передача
// ---------------------------------------------------------------------------

export function TransferTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { documents, notify, openFiles } = useStore();
  // Отправка и приём — один и тот же сеанс, поэтому состояние у них одно:
  // так подвал понимает, идёт ли передача, и может её остановить.
  const operation = useOperation<SendTicket | TransferResult>();
  const [side, setSide] = useState<'send' | 'receive'>('send');
  const [files, setFiles] = useState<string[]>(() => documents.map((doc) => doc.path));
  const [ticket, setTicket] = useState<SendTicket | null>(null);
  const [sessionId] = useState(() => `transfer-${Date.now()}`);
  const [progress, setProgress] = useState<TransferProgress | null>(null);
  const [code, setCode] = useState('');
  const [outputDir, setOutputDir] = useState('');
  const [directAddress, setDirectAddress] = useState('');
  // Сбой сеанса приходит событием, а не из вызова ядра: его сообщение
  // некуда спрятать в состояние операции, поэтому оно живёт отдельно.
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    let stopProgress: (() => void) | undefined;
    let stopFinish: (() => void) | undefined;

    api.onTransferProgress(setProgress).then((stop) => (stopProgress = stop));
    api
      .onTransferFinished((result) => {
        setProgress(null);
        setTicket(null);
        if (result.ok) {
          notify({
            kind: 'success',
            title: t('tools.protect.transferDoneTitle'),
            detail: t('tools.protect.transferFilesCount', { count: result.result?.files.length ?? 0 }),
          });
        } else {
          setFailure(result.error ?? t('tools.protect.transferFailed'));
        }
      })
      .then((stop) => (stopFinish = stop));

    return () => {
      stopProgress?.();
      stopFinish?.();
    };
  }, [notify, t]);

  const startSending = async () => {
    setFailure(null);
    const issued = await operation.run(() => api.startSend(files, sessionId));
    // У билета есть код, у результата приёма — файлы: так различаются два
    // исхода одной операции без лишнего состояния.
    if (issued && 'code' in issued) setTicket(issued);
  };

  const stopSending = async () => {
    await api.cancelTransfer(sessionId).catch(() => undefined);
    setTicket(null);
    setProgress(null);
  };

  const startReceiving = async () => {
    setFailure(null);
    const dir = outputDir || (await api.pickDirectory(t('tools.protect.pickReceivedDir')));
    if (!dir) return;
    setOutputDir(dir);
    try {
      const result = await operation.run(() =>
        api.receiveFiles(code, dir, directAddress || undefined, sessionId),
      );
      if (result && 'files' in result) {
        notify({
          kind: 'success',
          title: t('tools.protect.filesReceivedTitle'),
          detail: t('tools.protect.filesReceivedDetail', { count: result.files.length, size: formatBytes(result.bytes) }),
          outputs: result.files,
        });
        await openFiles(result.files.filter((file) => file.toLowerCase().endsWith('.pdf')));
      }
    } finally {
      setProgress(null);
    }
  };

  const run = () => (side === 'send' ? startSending() : startReceiving());

  // Пока билет выдан, главное действие недоступно: сеанс уже ждёт
  // получателя, а второй вызов заведёт лишний.
  const disabled = side === 'send' ? !files.length || ticket !== null : !code.trim();

  return (
    <ToolPanel
      wide
      title="tools.protect.transfer.title"
      description="tools.protect.transfer.description"
      icon={<Send className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={() => {
        void api.cancelTransfer(sessionId).catch(() => undefined);
        setTicket(null);
        setProgress(null);
      }}
      runLabel={actionKey('transfer')}
      disabled={disabled}
      footerExtra={
        ticket ? (
          <>
            <Button
              variant="ghost"
              icon={<Copy className="h-3.5 w-3.5" />}
              onClick={() => navigator.clipboard?.writeText(ticket.code)}
            >
              {t('tools.protect.copyCode')}
            </Button>
            <Button variant="danger" onClick={stopSending}>
              {t('common.cancel')}
            </Button>
          </>
        ) : undefined
      }
    >
      <div className="space-y-5">
        <Segmented
          value={side}
          onChange={setSide}
          options={[
            { value: 'send', label: t('tools.protect.send') },
            { value: 'receive', label: t('tools.protect.receive') },
          ]}
        />

        {failure && (
          <Callout kind="danger" title={t('tools.protect.failedTitle')}>
            {failure}
          </Callout>
        )}

        {progress && (
          <div className="space-y-2 rounded-xl border border-line bg-base p-4">
            <ProgressBar
              value={progress.fraction}
              label={`${progress.stage}: ${progress.fileName}`}
            />
            <p className="text-[11px] text-muted">
              {formatBytes(progress.bytesDone)} {t('tools.protect.progressOf')}{formatBytes(progress.bytesTotal)} ·{' '}
              {formatBytes(progress.bytesPerSecond)}{t('tools.protect.perSecond')}</p>
          </div>
        )}

        {side === 'send' ? (
          <>
            {ticket ? (
              <div className="space-y-3 rounded-xl border border-accent-line bg-accent-soft p-4 text-center">
                <p className="text-xs text-accent-soft-fg">{t('tools.protect.dictateCode')}</p>
                <p className="select-all font-mono text-xl font-semibold tracking-wide text-primary">
                  {ticket.code}
                </p>

                <div className="space-y-0.5 border-t border-accent-line pt-3 text-left">
                  <DataRow label={t('tools.protect.filesLabel')} value={ticket.fileCount} />
                  <DataRow label={t('tools.protect.volume')} value={formatBytes(ticket.totalSize)} />
                  <DataRow
                    label={t('tools.protect.codeValid')}
                    value={t('tools.protect.minutes', { count: Math.round(ticket.expiresInSeconds / 60) })}
                  />
                  {ticket.addresses.length > 0 && (
                    <DataRow
                      label={t('tools.protect.manualAddress')}
                      value={`${ticket.addresses[0]}:${ticket.port}`}
                    />
                  )}
                </div>

                <div className="flex items-center justify-center gap-2 text-[11px] text-accent-soft-fg">
                  <Radio className="h-3.5 w-3.5 animate-pulse" />
                  {t('tools.protect.waitingConnection')}
                </div>
              </div>
            ) : (
              <>
                <div className="flex items-center justify-between gap-2">
                  <p className="text-xs text-muted">
                    {files.length ? t('tools.protect.filesCount', { count: files.length }) : t('tools.common.emptyList')}
                  </p>
                  <Button
                    icon={<Plus className="h-3.5 w-3.5" />}
                    onClick={async () => {
                      const picked = await api.pickFiles([api.READABLE_FILTER], true);
                      if (picked.length) setFiles((current) => [...current, ...picked]);
                    }}
                  >
                    {t('common.add')}
                  </Button>
                </div>

                {files.length > 0 ? (
                  <ul className="max-h-40 space-y-1 overflow-y-auto rounded-lg border border-line p-2">
                    {files.map((path, index) => (
                      <li key={`${path}-${index}`} className="flex items-center gap-2 px-2 py-1">
                        <span className="min-w-0 flex-1 truncate text-xs text-secondary" title={path}>
                          {baseName(path)}
                        </span>
                        <IconButton
                          size="sm"
                          label={t('tools.common.removeFromList')}
                          icon={<X className="h-4 w-4" />}
                          className="hover:text-danger-fg"
                          onClick={() => setFiles((c) => c.filter((_, i) => i !== index))}
                        />
                      </li>
                    ))}
                  </ul>
                ) : (
                  <EmptyState
                    icon={<Send className="h-5 w-5" />}
                    title={t('tools.common.emptyList')}
                    description={t('tools.protect.transfer.emptyDescription')}
                  />
                )}
              </>
            )}
          </>
        ) : (
          <>
            <Field label={t('tools.protect.codeLabel')} hint={t('tools.protect.codeHint')}>
              <TextInput
                value={code}
                onChange={setCode}
                placeholder={t('tools.protect.codePlaceholder')}
                monospace
              />
            </Field>

            <Field label={t('tools.protect.whereToSave')}>
              <div className="flex gap-2">
                <TextInput value={outputDir} onChange={setOutputDir} placeholder={t('tools.common.pickFolder')} />
                <Button
                  onClick={async () => {
                    const dir = await api.pickDirectory(t('tools.protect.pickReceivedDir'));
                    if (dir) setOutputDir(dir);
                  }}
                >
                  {t('tools.common.browse')}</Button>
              </div>
            </Field>

            <details>
              <summary className="cursor-pointer text-[11px] text-muted">
                {t('tools.protect.cantFind')}
              </summary>
              <div className="mt-2">
                <Field
                  label={t('tools.protect.senderAddress')}
                  hint={t('tools.protect.senderAddressHint')}
                >
                  <TextInput
                    value={directAddress}
                    onChange={setDirectAddress}
                    placeholder="192.168.1.42:51234"
                    monospace
                  />
                </Field>
              </div>
            </details>
          </>
        )}

        <Callout kind="warning" title={t('tools.protect.whatIsProtectedTitle')}>
          <p>
            {t('tools.protect.protectedBody1')}
          </p>
          <p className="mt-2">
            {t('tools.protect.protectedBody2')}
          </p>
        </Callout>

        <p className="flex items-start gap-2 text-[11px] text-faint">
          <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          {t('tools.protect.trustOnly')}
        </p>
      </div>
    </ToolPanel>
  );
}
