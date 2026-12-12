import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  AudioCaptureMode,
  AudioSourcesInfo,
  VideoSourceItem,
} from '../../../main/audio/types';
import type { CaptureSelection, QualityPreset } from '../audio/mediaCapture';
import {
  loadCapturePreferences,
  saveCapturePreferences,
  type LastCapture,
} from '../storage/preferences';
import { findMatchingAppIndex } from './sourceMatching';

export type { CaptureSelection, QualityPreset };

interface SourcePickerModalProps {
  isOpen: boolean;
  onClose: () => void;
  onConfirm: (selection: CaptureSelection) => void;
}

function sourceDisplayName(source: VideoSourceItem): string {
  return source.name || (source.kind === 'screen' ? 'Tela' : 'Janela');
}

function normalizeForSearch(text: string): string {
  return text.normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase();
}

export function SourcePickerModal({ isOpen, onClose, onConfirm }: SourcePickerModalProps) {
  const [initialPrefs] = useState(() =>
    loadCapturePreferences(typeof window !== 'undefined' ? window.localStorage : null),
  );
  const lastCaptureRef = useRef<LastCapture | null>(initialPrefs.lastCapture ?? null);
  const [tab, setTab] = useState<'screen' | 'window'>(initialPrefs.lastCapture?.kind ?? 'screen');
  const [videoSources, setVideoSources] = useState<VideoSourceItem[]>([]);
  const [audioInfo, setAudioInfo] = useState<AudioSourcesInfo | null>(null);
  const [selectedSourceId, setSelectedSourceId] = useState<string>('');
  const selectedSourceIdRef = useRef('');
  const [audioMode, setAudioMode] = useState<AudioCaptureMode>(
    initialPrefs.lastCapture?.audioMode ?? initialPrefs.audioMode,
  );
  const [selectedAppIndex, setSelectedAppIndex] = useState<number | undefined>(undefined);
  const [quality, setQuality] = useState<QualityPreset>(
    initialPrefs.lastCapture?.quality ?? initialPrefs.quality,
  );
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const audioTouchedRef = useRef(false);
  const cardRef = useRef<HTMLDivElement | null>(null);
  const initialFocusDoneRef = useRef(false);

  const selectSourceId = useCallback((id: string) => {
    selectedSourceIdRef.current = id;
    setSelectedSourceId(id);
  }, []);

  const loadSources = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const [videos, audio] = await Promise.all([
        window.electronAPI.listVideoSources(),
        window.electronAPI.listAudioSources(),
      ]);
      setVideoSources(videos);
      setAudioInfo(audio);

      const last = lastCaptureRef.current;
      const byLastId = last ? videos.find((v) => v.id === last.sourceId) : undefined;
      const uniqueLastName =
        last && !byLastId
          ? videos.filter((v) => v.kind === last.kind && v.name === last.name).length === 1
            ? videos.find((v) => v.kind === last.kind && v.name === last.name)
            : undefined
          : undefined;
      const resolved =
        videos.find((v) => v.id === selectedSourceIdRef.current) ??
        byLastId ??
        uniqueLastName ??
        videos.find((v) => v.kind === 'screen') ??
        videos[0];
      selectSourceId(resolved?.id ?? '');

      setSelectedAppIndex((prev) => {
        if (prev !== undefined && audio.apps.some((a) => a.index === prev)) return prev;
        if (resolved?.kind === 'window' && audio.supportsAppIsolation) {
          const matched = findMatchingAppIndex(resolved.name, audio, resolved.id);
          if (matched !== undefined) return matched;
        }
        if (last?.audioMode === 'app') {
          const byPid = last.pid ? audio.apps.find((a) => a.pid === last.pid) : undefined;
          if (byPid) return byPid.index;
          const byBinary = last.binary
            ? audio.apps.find((a) => a.binary === last.binary && a.appName === last.appName)
            : undefined;
          if (byBinary) return byBinary.index;
        }
        // Never guess apps[0]: apps only play audio right now, and picking a
        // random one would record the wrong app's sound.
        return undefined;
      });

      setAudioMode((prev) => {
        if (prev === 'system' && !audio.supportsSystemAudio) {
          return 'none';
        }
        if (prev === 'app' && !audio.supportsAppIsolation) {
          return audio.supportsSystemAudio ? 'system' : 'none';
        }
        return prev;
      });
    } catch (err) {
      setLoadError(
        err instanceof Error ? err.message : 'Erro ao listar telas e aplicativos de áudio.',
      );
    } finally {
      setLoading(false);
    }
  }, [selectSourceId]);

  useEffect(() => {
    if (isOpen) {
      audioTouchedRef.current = false;
      setQuery('');
      initialFocusDoneRef.current = false;
      void loadSources();
    } else {
      setVideoSources([]);
      setAudioInfo(null);
    }
  }, [isOpen, loadSources]);

  // Capture focus on open, restore it on close/unmount.
  useEffect(() => {
    if (!isOpen) return;
    const previouslyFocused = document.activeElement as HTMLElement | null;
    return () => {
      previouslyFocused?.focus?.();
    };
  }, [isOpen]);

  // Move initial focus into the modal once sources are available.
  useEffect(() => {
    if (!isOpen || loading || initialFocusDoneRef.current) return;
    const card = cardRef.current;
    if (!card) return;
    const target =
      card.querySelector<HTMLElement>('[data-source-tile][aria-pressed="true"]') ??
      card.querySelector<HTMLElement>('[data-source-tile]');
    if (target) {
      target.focus();
      initialFocusDoneRef.current = true;
    } else if (videoSources.length === 0) {
      initialFocusDoneRef.current = true;
    }
  }, [isOpen, loading, videoSources]);

  useEffect(() => {
    if (!isOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [isOpen, onClose]);

  const { screenCount, windowCount } = useMemo(() => {
    let screens = 0;
    let windows = 0;
    for (const s of videoSources) {
      if (s.kind === 'screen') screens++;
      else windows++;
    }
    return { screenCount: screens, windowCount: windows };
  }, [videoSources]);

  const filteredSources = useMemo(() => {
    const byTab = videoSources.filter((s) => s.kind === tab);
    const q = normalizeForSearch(query.trim());
    if (!q) return byTab;
    return byTab.filter((s) => normalizeForSearch(sourceDisplayName(s)).includes(q));
  }, [videoSources, tab, query]);

  const selectedSource = useMemo(
    () => videoSources.find((s) => s.id === selectedSourceId) ?? null,
    [videoSources, selectedSourceId],
  );

  const applySelection = (source: VideoSourceItem) => {
    selectSourceId(source.id);
    let nextMode = audioMode;
    let nextAppIndex = selectedAppIndex;
    if (!audioTouchedRef.current) {
      if (source.kind === 'screen') {
        nextMode = audioInfo?.supportsSystemAudio ? 'system' : 'none';
      } else {
        const matchedIndex = audioInfo?.supportsAppIsolation
          ? findMatchingAppIndex(source.name, audioInfo, source.id)
          : undefined;
        if (matchedIndex !== undefined) {
          nextMode = 'app';
          nextAppIndex = matchedIndex;
          setSelectedAppIndex(matchedIndex);
        } else if (audioInfo?.supportsSystemAudio) {
          nextMode = 'system';
        } else {
          nextMode = 'none';
        }
      }
      setAudioMode(nextMode);
    }
    return { audioMode: nextMode, appIndex: nextAppIndex };
  };

  const handleSelectSource = (source: VideoSourceItem) => {
    applySelection(source);
  };

  const switchTab = (nextTab: 'screen' | 'window') => {
    setTab(nextTab);
    setQuery('');
    const current = videoSources.find((v) => v.id === selectedSourceIdRef.current);
    if (!current || current.kind !== nextTab) {
      const first = videoSources.find((v) => v.kind === nextTab);
      if (first) selectSourceId(first.id);
    }
  };

  if (!isOpen) return null;

  const canConfirm =
    selectedSource !== null && (audioMode !== 'app' || selectedAppIndex !== undefined);

  const confirmSelection = (
    source: VideoSourceItem,
    modeOverride?: AudioCaptureMode,
    appIndexOverride?: number,
  ) => {
    const effectiveMode = modeOverride ?? audioMode;
    const effectiveAppIndex = appIndexOverride ?? selectedAppIndex;
    if (effectiveMode === 'app' && effectiveAppIndex === undefined) return;
    saveCapturePreferences(typeof window !== 'undefined' ? window.localStorage : null, {
      quality,
      audioMode: effectiveMode,
    });
    const selectedApp =
      effectiveMode === 'app'
        ? audioInfo?.apps.find((a) => a.index === effectiveAppIndex)
        : undefined;
    onConfirm({
      videoSource: source,
      audioMode: effectiveMode,
      captureMethod: audioInfo?.captureMethod ?? 'none',
      appIndex: effectiveMode === 'app' ? effectiveAppIndex : undefined,
      appName: selectedApp?.appName,
      binary: selectedApp?.binary,
      pid: selectedApp?.pid,
      quality,
    });
  };

  const selectedApp = audioInfo?.apps.find((a) => a.index === selectedAppIndex);
  const audioSummary =
    audioMode === 'none'
      ? 'Sem áudio'
      : audioMode === 'system'
        ? 'Áudio do sistema'
        : `Áudio: ${selectedApp?.appName ?? 'app não selecionado'}`;
  const footerSummary = selectedSource
    ? `${sourceDisplayName(selectedSource)} • ${audioSummary} • ${quality}`
    : 'Nenhuma fonte selecionada';
  const confirmBlockReason = !selectedSource
    ? 'Selecione uma tela ou janela'
    : audioMode === 'app' && selectedAppIndex === undefined
      ? 'Selecione o aplicativo com áudio'
      : null;

  const handleCardKeyDown = (event: React.KeyboardEvent) => {
    const card = cardRef.current;
    if (event.key === 'Tab' && card) {
      const focusables = Array.from(
        card.querySelectorAll<HTMLElement>(
          'button:not([disabled]), input:not([disabled]), select:not([disabled])',
        ),
      ).filter((el) => el.tabIndex >= 0);
      if (focusables.length === 0) return;
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
      return;
    }

    const target = event.target as HTMLElement;
    const tileId = target.dataset?.sourceTile;
    if (tileId && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      const source = videoSources.find((v) => v.id === tileId);
      if (source) confirmSelection(source);
      return;
    }
    if (tileId && event.key.startsWith('Arrow')) {
      event.preventDefault();
      const tiles = Array.from(card?.querySelectorAll<HTMLElement>('[data-source-tile]') ?? []);
      const idx = tiles.findIndex((el) => el.dataset.sourceTile === tileId);
      const delta = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1;
      const next = tiles[idx + delta];
      next?.focus();
      return;
    }
    if (event.key === 'Enter') {
      const tag = target.tagName;
      if (tag === 'BUTTON' || tag === 'SELECT' || tag === 'INPUT' || tag === 'TEXTAREA') return;
      if (selectedSource) confirmSelection(selectedSource);
    }
  };

  const handleTabsKeyDown = (event: React.KeyboardEvent) => {
    if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
    event.preventDefault();
    const nextTab = tab === 'screen' ? 'window' : 'screen';
    switchTab(nextTab);
    cardRef.current?.querySelector<HTMLElement>(`[data-tab="${nextTab}"]`)?.focus();
  };

  return (
    <div
      className="modal-backdrop"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={cardRef}
        className="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="source-picker-title"
        onKeyDown={handleCardKeyDown}
      >
        <div className="modal-header">
          <h2 id="source-picker-title">Selecionar Tela ou Aplicativo</h2>
          <button className="btn btn-secondary" onClick={onClose}>
            Cancelar
          </button>
        </div>

        <div className="tabs-row">
          <div
            className="tabs"
            role="tablist"
            aria-label="Tipo de fonte"
            onKeyDown={handleTabsKeyDown}
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'screen'}
              data-tab="screen"
              className={`tab-btn ${tab === 'screen' ? 'active' : ''}`}
              onClick={() => switchTab('screen')}
            >
              Telas ({screenCount})
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'window'}
              data-tab="window"
              className={`tab-btn ${tab === 'window' ? 'active' : ''}`}
              onClick={() => switchTab('window')}
            >
              Janelas ({windowCount})
            </button>
          </div>
          <button
            className="btn btn-secondary"
            onClick={() => void loadSources()}
            disabled={loading}
          >
            {loading ? 'Atualizando...' : 'Atualizar'}
          </button>
        </div>

        <input
          type="search"
          className="input"
          style={{ maxWidth: 280 }}
          aria-label="Buscar fontes pelo nome"
          placeholder="Buscar pelo nome…"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />

        {loadError && (
          <div className="error-banner" role="alert">
            <span>{loadError}</span>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => void loadSources()}
            >
              Tentar novamente
            </button>
          </div>
        )}

        <div className="sources-grid" aria-busy={loading}>
          {filteredSources.map((source) => (
            <button
              key={source.id}
              type="button"
              data-source-tile={source.id}
              disabled={loading}
              aria-pressed={source.id === selectedSourceId}
              aria-label={`${sourceDisplayName(source)} (${source.kind === 'screen' ? 'Tela' : 'Janela'})`}
              className={`source-tile ${source.id === selectedSourceId ? 'selected' : ''}`}
              onClick={() => handleSelectSource(source)}
              onDoubleClick={() => {
                const eff = applySelection(source);
                confirmSelection(source, eff.audioMode, eff.appIndex);
              }}
            >
              <img src={source.thumbnailDataUrl} alt="" />
              <span className="source-name" title={sourceDisplayName(source)}>
                {source.iconDataUrl && (
                  <img className="source-icon" src={source.iconDataUrl} alt="" aria-hidden="true" />
                )}
                {sourceDisplayName(source)}
              </span>
            </button>
          ))}
          {loading && <div className="video-placeholder">Carregando telas e apps…</div>}
          {!loading && !loadError && filteredSources.length === 0 && query.trim() && (
            <div className="video-placeholder">
              Nenhum resultado para “{query.trim()}”.{' '}
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => setQuery('')}
              >
                Limpar busca
              </button>
            </div>
          )}
          {!loading && !loadError && filteredSources.length === 0 && !query.trim() && (
            <div className="video-placeholder">Nenhuma fonte disponível nesta aba.</div>
          )}
        </div>

        <div className="audio-panel">
          <span className="field-label">Captura de Áudio</span>
          <div className="radio-row">
            <label className="radio-chip">
              <input
                type="radio"
                name="audioMode"
                checked={audioMode === 'none'}
                onChange={() => {
                  audioTouchedRef.current = true;
                  setAudioMode('none');
                }}
              />
              Sem áudio
            </label>

            <label
              className={`radio-chip ${!audioInfo?.supportsSystemAudio ? 'disabled' : ''}`}
              title={!audioInfo?.supportsSystemAudio ? 'Não suportado nesta plataforma' : undefined}
            >
              <input
                type="radio"
                name="audioMode"
                disabled={!audioInfo?.supportsSystemAudio}
                checked={audioMode === 'system'}
                onChange={() => {
                  audioTouchedRef.current = true;
                  setAudioMode('system');
                }}
              />
              Áudio do sistema inteiro
            </label>

            <label
              className={`radio-chip ${!audioInfo?.supportsAppIsolation ? 'disabled' : ''}`}
              title={
                !audioInfo?.supportsAppIsolation ? 'Não suportado nesta plataforma' : undefined
              }
            >
              <input
                type="radio"
                name="audioMode"
                disabled={!audioInfo?.supportsAppIsolation}
                checked={audioMode === 'app'}
                onChange={() => {
                  audioTouchedRef.current = true;
                  setAudioMode('app');
                }}
              />
              Áudio isolado por aplicativo
            </label>
          </div>

          {audioInfo?.captureMethod === 'display-media' && (
            <span className="field-label" style={{ opacity: 0.8 }}>
              No Windows, a captura transmite o áudio do sistema inteiro via loopback.
            </span>
          )}

          {audioMode === 'system' && audioInfo?.captureMethod === 'pcm-ipc' && (
            <span className="field-label" style={{ opacity: 0.8 }}>
              Discord, Vesktop e Salinha são removidos automaticamente do áudio para evitar eco.
            </span>
          )}

          {audioMode === 'app' && (
            <div className="field-group">
              <label className="field-label" htmlFor="app-audio-select">
                {audioInfo?.platform === 'win32'
                  ? 'Aplicativo ou janela (WASAPI)'
                  : 'Aplicativo com áudio ativo (PipeWire)'}
              </label>
              <div style={{ display: 'flex', gap: 8 }}>
                <select
                  id="app-audio-select"
                  className="select"
                  value={selectedAppIndex ?? ''}
                  onChange={(e) => {
                    audioTouchedRef.current = true;
                    setSelectedAppIndex(Number(e.target.value));
                  }}
                >
                  {audioInfo?.apps.length === 0 && (
                    <option value="">Nenhum app reproduzindo áudio no momento</option>
                  )}
                  {audioInfo?.apps.map((app) => (
                    <option key={app.index} value={app.index}>
                      {app.appName}
                      {app.mediaName ? ` — ${app.mediaName}` : ''}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={loading}
                  onClick={() => void loadSources()}
                >
                  Recarregar
                </button>
              </div>
              {audioInfo && audioInfo.apps.length === 0 && (
                <span className="field-hint">
                  Nenhum app reproduzindo áudio no momento. Reproduza algo e clique em Recarregar.
                </span>
              )}
            </div>
          )}
        </div>

        <div className="field-group">
          <label className="field-label" htmlFor="quality-select">
            Qualidade da Transmissão
          </label>
          <select
            id="quality-select"
            className="select"
            value={quality}
            onChange={(e) => setQuality(e.target.value as QualityPreset)}
          >
            <option value="720p15">720p — 15 FPS (ultra leve)</option>
            <option value="720p30">720p — 30 FPS (recomendado — leve)</option>
            <option value="1080p30">1080p — 30 FPS</option>
            <option value="1080p60">1080p — 60 FPS (alta fluidez)</option>
          </select>
        </div>

        <div className="modal-footer">
          <span className="field-hint" aria-live="polite">
            {footerSummary}
          </span>
          <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
            {confirmBlockReason && <span className="field-hint warning">{confirmBlockReason}</span>}
            <button className="btn btn-secondary" onClick={onClose}>
              Cancelar
            </button>
            <button
              className="btn btn-primary"
              disabled={!canConfirm || loading}
              title={confirmBlockReason ?? undefined}
              onClick={() => {
                if (selectedSource) confirmSelection(selectedSource);
              }}
            >
              Iniciar Transmissão
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
