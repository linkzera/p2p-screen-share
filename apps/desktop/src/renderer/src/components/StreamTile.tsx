import { memo, useEffect, useRef, useState } from 'react';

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
  audioBadge?: string;
  onVolumeChange?: (id: string, volume: number) => void;
  onToggleMute?: (id: string) => void;
  onToggleFocus?: (id: string) => void;
  onHide?: (id: string) => void;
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
  audioBadge,
  onVolumeChange,
  onToggleMute,
  onToggleFocus,
  onHide,
}: StreamTileProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const [previewHidden, setPreviewHidden] = useState(false);
  const [documentHidden, setDocumentHidden] = useState(
    () => typeof document !== 'undefined' && document.hidden,
  );

  useEffect(() => {
    if (!isLocal || typeof document === 'undefined') return;
    const handleVisibility = () => setDocumentHidden(document.hidden);
    document.addEventListener('visibilitychange', handleVisibility);
    return () => document.removeEventListener('visibilitychange', handleVisibility);
  }, [isLocal]);

  const pauseLocalPreview = isLocal && (previewHidden || documentHidden);

  useEffect(() => {
    const videoEl = videoRef.current;
    if (!videoEl) return;

    const targetStream = pauseLocalPreview ? null : stream;
    if (videoEl.srcObject !== targetStream) {
      videoEl.srcObject = targetStream;
    }

    if (targetStream) {
      void videoEl.play().catch(() => {});
    }
  }, [stream, pauseLocalPreview]);

  useEffect(() => {
    const videoEl = videoRef.current;
    if (!videoEl) return;
    videoEl.volume = isLocal ? 0 : volume;
    videoEl.muted = isLocal || muted;
  }, [isLocal, volume, muted]);

  const effectivePercent = Math.round((muted ? 0 : volume) * 100);

  return (
    <section
      className={`stream-tile ${isFocused ? 'is-focused' : ''} ${isLocal ? 'is-local' : ''}`}
      data-stream-id={id}
    >
      <div className="stream-tile-header">
        <div className="stream-tile-title">
          <span className="live-dot" />
          <span className="stream-tile-name" title={label}>
            {label}
          </span>
          {audioBadge && (
            <span className="status-pill" title={audioBadge}>
              {audioBadge}
            </span>
          )}
          {statusText && (
            <span className="status-pill" title={statusText}>
              {statusText}
            </span>
          )}
        </div>
        <div className="stream-tile-actions">
          {isLocal && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => setPreviewHidden((prev) => !prev)}
            >
              {previewHidden ? 'Mostrar prévia' : 'Ocultar prévia'}
            </button>
          )}
          {canFocus && onToggleFocus && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => onToggleFocus(id)}
            >
              {isFocused ? 'Grade' : 'Destacar'}
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={!stream || pauseLocalPreview}
            onClick={() => void videoRef.current?.requestFullscreen()}
          >
            Tela Cheia
          </button>
          {onHide && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              title={isLocal ? 'Ocultar sua prévia local' : 'Não ver esta transmissão'}
              onClick={() => onHide(id)}
            >
              Ocultar
            </button>
          )}
        </div>
      </div>

      <div className="stream-tile-video">
        <video ref={videoRef} autoPlay playsInline muted={isLocal || muted} />
        {!stream && <div className="video-placeholder">Conectando à transmissão...</div>}
        {stream && pauseLocalPreview && (
          <div className="video-placeholder">
            Prévia local pausada para economizar CPU/GPU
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
              onClick={() => onToggleMute?.(id)}
            >
              {muted ? 'Ativar Áudio' : 'Silenciar'}
            </button>
            <label className="field-label" htmlFor={`volume-${id}`}>
              Volume
            </label>
            <input
              id={`volume-${id}`}
              className="volume-slider"
              type="range"
              min={0}
              max={1}
              step={0.05}
              value={muted ? 0 : volume}
              onChange={(e) => onVolumeChange?.(id, Number(e.target.value))}
            />
            <span className="volume-percent">{effectivePercent}%</span>
          </>
        )}
      </div>
    </section>
  );
});
