import { memo } from 'react';
import { EyeIcon, EyeOffIcon } from './icons';

interface ParticipantChipProps {
  /** Stable id used for hide/show actions ('local' or the peerId). */
  id: string;
  /** Display name without decoration. */
  name: string;
  isLocal?: boolean;
  /** Whether a stream exists (peer is streaming or a stream arrived). */
  hasStream: boolean;
  /** Effective streaming flag driving the highlighted chip style. */
  streaming: boolean;
  /** RTC connection state for remote peers (drives the amber dot). */
  rtcState?: string;
  hidden: boolean;
  /** Remote peer hid MY stream: my video sending is paused for them. */
  pausedByMe?: boolean;
  onToggle: (id: string) => void;
}

export const ParticipantChip = memo(function ParticipantChip({
  id,
  name,
  isLocal = false,
  hasStream,
  streaming,
  rtcState,
  hidden,
  pausedByMe = false,
  onToggle,
}: ParticipantChipProps) {
  const displayName = isLocal ? `${name} (Você)` : name;
  const dotClass = hidden
    ? 'hidden-dot'
    : hasStream && rtcState && rtcState !== 'connected'
      ? 'connecting-dot'
      : hasStream
        ? 'live-dot'
        : 'idle-dot';
  const suffix = `${hidden ? ' · oculta' : ''}${pausedByMe ? ' · vídeo pausado' : ''}`;
  const title = [
    displayName,
    hidden ? 'transmissão oculta para você' : '',
    pausedByMe
      ? 'ocultou sua tela; envio de vídeo pausado para este participante (áudio segue)'
      : '',
  ]
    .filter(Boolean)
    .join(' — ');

  return (
    <span
      className={`participant-chip ${streaming ? 'streaming' : ''} ${hidden ? 'hidden-stream' : ''}`}
      title={title}
    >
      <span className={dotClass} aria-hidden="true" />
      <span className="participant-name">
        {displayName}
        {suffix}
      </span>
      {hasStream && (
        <button
          type="button"
          className={`participant-toggle ${hidden ? 'is-hidden' : ''}`}
          aria-pressed={hidden}
          aria-label={hidden ? `Mostrar tela de ${displayName}` : `Ocultar tela de ${displayName}`}
          onClick={() => onToggle(id)}
        >
          {hidden ? <EyeIcon size={12} /> : <EyeOffIcon size={12} />}
          {hidden ? 'Ver tela' : 'Ocultar'}
        </button>
      )}
    </span>
  );
});
