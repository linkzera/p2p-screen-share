import { useCallback, useEffect, useMemo, useState } from 'react';
import type {
  AudioCaptureMode,
  AudioSourcesInfo,
  VideoSourceItem,
} from '../../../main/audio/types';
import type { CaptureSelection, QualityPreset } from '../audio/mediaCapture';
import { loadCapturePreferences, saveCapturePreferences } from '../storage/preferences';
import { findMatchingAppIndex } from './sourceMatching';

export type { CaptureSelection, QualityPreset };

interface SourcePickerModalProps {
  isOpen: boolean;
  onClose: () => void;
  onConfirm: (selection: CaptureSelection) => void;
}

export function SourcePickerModal({ isOpen, onClose, onConfirm }: SourcePickerModalProps) {
  const [tab, setTab] = useState<'screen' | 'window'>('screen');
  const [videoSources, setVideoSources] = useState<VideoSourceItem[]>([]);
  const [audioInfo, setAudioInfo] = useState<AudioSourcesInfo | null>(null);
  const [selectedSourceId, setSelectedSourceId] = useState<string>('');
  const [audioMode, setAudioMode] = useState<AudioCaptureMode>(
    () =>
      loadCapturePreferences(typeof window !== 'undefined' ? window.localStorage : null).audioMode,
  );
  const [selectedAppIndex, setSelectedAppIndex] = useState<number | undefined>(undefined);
  const [quality, setQuality] = useState<QualityPreset>(
    () =>
      loadCapturePreferences(typeof window !== 'undefined' ? window.localStorage : null).quality,
  );
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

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

      setSelectedSourceId((prev) => {
        if (prev && videos.some((v) => v.id === prev)) return prev;
        return videos.find((v) => v.kind === 'screen')?.id ?? videos[0]?.id ?? '';
      });

      if (audio.apps.length > 0) {
        setSelectedAppIndex((prev) =>
          prev !== undefined && audio.apps.some((a) => a.index === prev)
            ? prev
            : audio.apps[0]?.index,
        );
      } else {
        setSelectedAppIndex(undefined);
      }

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
  }, []);

  useEffect(() => {
    if (isOpen) {
      void loadSources();
    } else {
      setVideoSources([]);
    }
  }, [isOpen, loadSources]);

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

  const filteredSources = useMemo(
    () => videoSources.filter((s) => s.kind === tab),
    [videoSources, tab],
  );

  const selectedSource = useMemo(
    () => videoSources.find((s) => s.id === selectedSourceId) ?? null,
    [videoSources, selectedSourceId],
  );

  const handleSelectSource = (source: VideoSourceItem) => {
    setSelectedSourceId(source.id);
    if (source.kind === 'screen') {
      setAudioMode(audioInfo?.supportsSystemAudio ? 'system' : 'none');
    } else {
      const matchedIndex = audioInfo?.supportsAppIsolation
        ? findMatchingAppIndex(source.name, audioInfo, source.id)
        : undefined;
      if (matchedIndex !== undefined) {
        setAudioMode('app');
        setSelectedAppIndex(matchedIndex);
      } else if (audioInfo?.supportsSystemAudio) {
        setAudioMode('system');
      } else {
        setAudioMode('none');
      }
    }
  };

  if (!isOpen) return null;

  const canConfirm =
    selectedSource !== null && (audioMode !== 'app' || selectedAppIndex !== undefined);

  return (
    <div
      className="modal-backdrop"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="source-picker-title"
      >
        <div className="modal-header">
          <h2 id="source-picker-title">Selecionar Tela ou Aplicativo</h2>
          <button className="btn btn-secondary" onClick={onClose}>
            Cancelar
          </button>
        </div>

        <div className="tabs-row">
          <div className="tabs">
            <button
              className={`tab-btn ${tab === 'screen' ? 'active' : ''}`}
              onClick={() => setTab('screen')}
            >
              Telas ({screenCount})
            </button>
            <button
              className={`tab-btn ${tab === 'window' ? 'active' : ''}`}
              onClick={() => setTab('window')}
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

        <div className="sources-grid">
          {filteredSources.map((source) => (
            <button
              key={source.id}
              type="button"
              className={`source-tile ${source.id === selectedSourceId ? 'selected' : ''}`}
              onClick={() => handleSelectSource(source)}
            >
              <img src={source.thumbnailDataUrl} alt={source.name} />
              <span className="source-name" title={source.name}>
                {source.iconDataUrl && (
                  <img className="source-icon" src={source.iconDataUrl} alt="" aria-hidden="true" />
                )}
                {source.name}
              </span>
            </button>
          ))}
          {loadError && (
            <div className="error-banner" role="alert">
              {loadError}
            </div>
          )}
          {filteredSources.length === 0 && !loadError && (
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
                onChange={() => setAudioMode('none')}
              />
              Sem áudio
            </label>

            <label className={`radio-chip ${!audioInfo?.supportsSystemAudio ? 'disabled' : ''}`}>
              <input
                type="radio"
                name="audioMode"
                disabled={!audioInfo?.supportsSystemAudio}
                checked={audioMode === 'system'}
                onChange={() => setAudioMode('system')}
              />
              Áudio do sistema inteiro
            </label>

            <label className={`radio-chip ${!audioInfo?.supportsAppIsolation ? 'disabled' : ''}`}>
              <input
                type="radio"
                name="audioMode"
                disabled={!audioInfo?.supportsAppIsolation}
                checked={audioMode === 'app'}
                onChange={() => setAudioMode('app')}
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
                  onChange={(e) => setSelectedAppIndex(Number(e.target.value))}
                >
                  {audioInfo?.apps.length === 0 && (
                    <option value="">Nenhum app reproduzindo áudio no momento</option>
                  )}
                  {audioInfo?.apps.map((app) => (
                    <option key={app.index} value={app.index}>
                      {app.appName}
                      {app.mediaName ? ` — ${app.mediaName}` : ''} (#{app.index})
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => void loadSources()}
                >
                  Recarregar
                </button>
              </div>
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
          <button className="btn btn-secondary" onClick={onClose}>
            Cancelar
          </button>
          <button
            className="btn btn-primary"
            disabled={!canConfirm}
            onClick={() => {
              if (!selectedSource) return;
              saveCapturePreferences(typeof window !== 'undefined' ? window.localStorage : null, {
                quality,
                audioMode,
              });
              const selectedApp =
                audioMode === 'app'
                  ? audioInfo?.apps.find((a) => a.index === selectedAppIndex)
                  : undefined;
              onConfirm({
                videoSource: selectedSource,
                audioMode,
                captureMethod: audioInfo?.captureMethod ?? 'none',
                appIndex: audioMode === 'app' ? selectedAppIndex : undefined,
                appName: selectedApp?.appName,
                binary: selectedApp?.binary,
                pid: selectedApp?.pid,
                quality,
              });
            }}
          >
            Iniciar Transmissão
          </button>
        </div>
      </div>
    </div>
  );
}
