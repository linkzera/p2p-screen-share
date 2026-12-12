import { useEffect, useRef } from 'react';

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
  onVolumeChange?: (volume: number) => void;
  onToggleMute?: () => void;
  onToggleFocus?: () => void;
  onHide?: () => void;
}

export function StreamTile({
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

  useEffect(() => {
    const videoEl = videoRef.current;
    if (!videoEl) return;

    if (videoEl.srcObject !== stream) {
      videoEl.srcObject = stream;
    }

    videoEl.volume = isLocal ? 0 : volume;
    videoEl.muted = isLocal || muted;

    if (stream) {
      void videoEl.play().catch(() => {});
    }
  }, [stream, isLocal, volume, muted]);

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
          {audioBadge && <span className="status-pill">{audioBadge}</span>}
          {statusText && <span className="status-pill">{statusText}</span>}
        </div>
        <div className="stream-tile-actions">
          {canFocus && onToggleFocus && (
            <button type="button" className="btn btn-secondary btn-sm" onClick={onToggleFocus}>
              {isFocused ? 'Grade' : 'Destacar'}
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={!stream}
            onClick={() => void videoRef.current?.requestFullscreen()}
          >
            Tela Cheia
          </button>
          {onHide && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              title={isLocal ? 'Ocultar sua prévia local' : 'Não ver esta transmissão'}
              onClick={onHide}
            >
              Ocultar
            </button>
          )}
        </div>
      </div>

      <div className="stream-tile-video">
        <video ref={videoRef} autoPlay playsInline muted={isLocal || muted} />
        {!stream && <div className="video-placeholder">Conectando à transmissão...</div>}
      </div>

      <div className="stream-tile-footer">
        {isLocal ? (
          <span className="local-preview-note">
            Prévia local (áudio silenciado para evitar eco)
          </span>
        ) : (
          <>
            <button type="button" className="btn btn-secondary btn-sm" onClick={onToggleMute}>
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
              onChange={(e) => onVolumeChange?.(Number(e.target.value))}
            />
            <span className="volume-percent">{effectivePercent}%</span>
          </>
        )}
      </div>
    </section>
  );
}
