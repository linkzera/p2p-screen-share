import { memo, useEffect, useRef, useState } from 'react';
import {
  EyeIcon,
  EyeOffIcon,
  FocusIcon,
  MaximizeIcon,
  Volume2Icon,
  VolumeXIcon,
  XIcon,
} from './icons';

interface StreamTileProps {
  id: string;
  label: string;
  stream: MediaStream | null;
  isLocal: boolean;
  isFocused: boolean;
  canFocus: boolean;
  volume: number;
  muted: boolean;
  statusText?: string;
  statusKind?: 'warning' | 'error';
  audioBadge?: string;
  qualityBadge?: string;
  qualityBadgeTitle?: string;
  statsBadge?: string;
  onVolumeChange?: (id: string, volume: number) => void;
  onToggleMute?: (id: string) => void;
  onToggleFocus?: (id: string) => void;
  onHide?: (id: string) => void;
}

const visibilityListeners = new Set<() => void>();
let visibilityAttached = false;

function handleDocumentVisibilityChange() {
  for (const listener of visibilityListeners) {
    listener();
  }
}

function subscribeDocumentHidden(listener: () => void): () => void {
  if (typeof document === 'undefined') return () => {};
  if (!visibilityAttached) {
    document.addEventListener('visibilitychange', handleDocumentVisibilityChange);
    visibilityAttached = true;
  }
  visibilityListeners.add(listener);
  return () => {
    visibilityListeners.delete(listener);
    if (visibilityListeners.size === 0 && visibilityAttached) {
      document.removeEventListener('visibilitychange', handleDocumentVisibilityChange);
      visibilityAttached = false;
    }
  };
}

export const StreamTile = memo(function StreamTile({
  id,
  label,
  stream,
  isLocal,
  isFocused,
  canFocus,
  volume,
  muted,
  statusText,
  statusKind,
  audioBadge,
  qualityBadge,
  qualityBadgeTitle,
  statsBadge,
  onVolumeChange,
  onToggleMute,
  onToggleFocus,
  onHide,
}: StreamTileProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const sliderRef = useRef<HTMLInputElement | null>(null);
  const [previewHidden, setPreviewHidden] = useState(false);
  const [volumeDraft, setVolumeDraft] = useState(volume);
  const [documentHidden, setDocumentHidden] = useState(
    () => typeof document !== 'undefined' && document.hidden,
  );

  useEffect(() => {
    return subscribeDocumentHidden(() => setDocumentHidden(document.hidden));
  }, []);

  // Sync the draft from props unless the slider currently has focus (dragging).
  useEffect(() => {
    if (document.activeElement !== sliderRef.current) {
      setVolumeDraft(volume);
    }
  }, [volume]);

  const pauseLocalPreview = isLocal && previewHidden;
  const pausePreview = pauseLocalPreview || documentHidden;

  useEffect(() => {
    const videoEl = videoRef.current;
    if (!videoEl) return;

    const targetStream = pausePreview ? null : stream;
    if (videoEl.srcObject !== targetStream) {
      videoEl.srcObject = targetStream;
    }

    if (targetStream) {
      void videoEl.play().catch(() => {});
    } else {
      videoEl.pause();
    }
  }, [stream, pausePreview]);

  useEffect(() => {
    const videoEl = videoRef.current;
    if (videoEl) {
      videoEl.volume = 0;
      videoEl.muted = true;
    }
    const audioEl = audioRef.current;
    if (!audioEl) return;
    if (audioEl.srcObject !== stream) {
      audioEl.srcObject = stream;
    }
    audioEl.volume = volume;
    audioEl.muted = isLocal || muted;
    if (stream && !isLocal) {
      void audioEl.play().catch(() => {});
    } else {
      audioEl.pause();
    }
  }, [stream, isLocal, volume, muted]);

  const commitVolume = () => {
    if (volumeDraft !== volume) {
      onVolumeChange?.(id, volumeDraft);
    }
  };

  const commitOnKeyUp = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (
      event.key.startsWith('Arrow') ||
      event.key === 'Home' ||
      event.key === 'End' ||
      event.key === 'PageUp' ||
      event.key === 'PageDown'
    ) {
      commitVolume();
    }
  };

  const effectivePercent = Math.round((muted ? 0 : volumeDraft) * 100);
  const fullscreenDisabledReason = !stream
    ? 'Aguardando transmissão…'
    : pausePreview
      ? 'Prévia pausada'
      : null;

  return (
    <section
      className={`stream-tile ${isFocused ? 'is-focused' : ''} ${isLocal ? 'is-local' : ''}`}
      data-stream-id={id}
      aria-label={`Transmissão de ${label}`}
    >
      <div className="stream-tile-header">
        <div className="stream-tile-title">
          <span
            className={stream ? 'live-dot' : 'idle-dot'}
            title={stream ? 'Ao vivo' : 'Conectando'}
            aria-hidden="true"
          />
          <span className="stream-tile-name" title={label}>
            {label}
          </span>
          {audioBadge && (
            <span className="status-pill" title={audioBadge}>
              {audioBadge}
            </span>
          )}
          {qualityBadge && (
            <span className="status-pill" title={qualityBadgeTitle ?? qualityBadge}>
              {qualityBadge}
            </span>
          )}
          {statsBadge && (
            <span className="status-pill" title={statsBadge}>
              {statsBadge}
            </span>
          )}
          {statusText && (
            <span
              className={`status-pill${statusKind ? ` is-${statusKind}` : ''}`}
              title={statusText}
            >
              {statusText}
            </span>
          )}
        </div>
        <div className="stream-tile-actions">
          {isLocal && (
            <button
              type="button"
              className="btn btn-secondary btn-icon"
              aria-pressed={previewHidden}
              aria-label={
                previewHidden ? `Mostrar prévia de ${label}` : `Ocultar prévia de ${label}`
              }
              title={previewHidden ? 'Mostrar prévia' : 'Ocultar prévia'}
              onClick={() => setPreviewHidden((prev) => !prev)}
            >
              {previewHidden ? <EyeIcon /> : <EyeOffIcon />}
            </button>
          )}
          {canFocus && onToggleFocus && (
            <button
              type="button"
              className="btn btn-secondary btn-icon"
              aria-pressed={isFocused}
              aria-label={
                isFocused ? `Voltar à grade (${label})` : `Destacar transmissão de ${label}`
              }
              title={isFocused ? 'Grade' : 'Destacar'}
              onClick={() => onToggleFocus(id)}
            >
              <FocusIcon />
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-icon"
            disabled={!stream || pausePreview}
            aria-label={`Tela cheia — ${label}`}
            title={fullscreenDisabledReason ?? `Tela cheia — ${label}`}
            onClick={() => void videoRef.current?.requestFullscreen().catch(() => {})}
          >
            <MaximizeIcon />
          </button>
          {onHide && (
            <button
              type="button"
              className="btn btn-secondary btn-icon"
              aria-label={
                isLocal ? `Remover prévia de ${label} da grade` : `Ocultar transmissão de ${label}`
              }
              title={isLocal ? 'Remover da grade' : 'Ocultar'}
              onClick={() => onHide(id)}
            >
              {isLocal ? <XIcon /> : <EyeOffIcon />}
            </button>
          )}
        </div>
      </div>

      <div className="stream-tile-video">
        <video ref={videoRef} autoPlay playsInline muted />
        {!isLocal && <audio ref={audioRef} autoPlay playsInline hidden />}
        {!stream &&
          (statusText === 'Falha na conexão' ? (
            <div className="video-placeholder">
              Não foi possível receber esta transmissão de {label}. Avise o participante para parar
              e transmitir de novo.
            </div>
          ) : (
            <div className="video-placeholder">{statusText ?? 'Conectando à transmissão...'}</div>
          ))}
        {stream && pausePreview && (
          <div className="video-placeholder">
            {documentHidden
              ? 'Prévia pausada (janela oculta) para economizar CPU/GPU'
              : 'Prévia local pausada para economizar CPU/GPU'}
          </div>
        )}
      </div>

      <div className="stream-tile-footer">
        {isLocal ? (
          <span className="local-preview-note">
            Prévia local (áudio silenciado para evitar eco)
          </span>
        ) : (
          <>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              aria-pressed={muted}
              aria-label={muted ? `Ativar áudio de ${label}` : `Silenciar áudio de ${label}`}
              onClick={() => onToggleMute?.(id)}
            >
              {muted ? <VolumeXIcon size={14} /> : <Volume2Icon size={14} />}
              {muted ? 'Ativar Áudio' : 'Silenciar'}
            </button>
            <label className="field-label" htmlFor={`volume-${id}`}>
              Volume
            </label>
            <input
              ref={sliderRef}
              id={`volume-${id}`}
              className="volume-slider"
              type="range"
              min={0}
              max={1}
              step={0.05}
              disabled={muted}
              value={volumeDraft}
              aria-label={`Volume de ${label}`}
              aria-valuetext={`${effectivePercent}%`}
              onChange={(e) => {
                const next = Number(e.target.value);
                setVolumeDraft(next);
                if (videoRef.current) {
                  videoRef.current.volume = next;
                }
              }}
              onPointerUp={commitVolume}
              onBlur={commitVolume}
              onKeyUp={commitOnKeyUp}
            />
            <span className="volume-percent">{effectivePercent}%</span>
          </>
        )}
      </div>
    </section>
  );
});
