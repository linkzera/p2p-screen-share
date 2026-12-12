// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ParticipantChip } from './ParticipantChip';

afterEach(() => cleanup());

describe('ParticipantChip', () => {
  it('shows hidden suffix and announces toggle state with the peer name', () => {
    const onToggle = vi.fn();
    render(
      <ParticipantChip id="peer-1" name="Alice" hasStream streaming hidden onToggle={onToggle} />,
    );
    expect(screen.getByText(/Alice · oculta/)).toBeTruthy();
    const button = screen.getByRole('button', { name: 'Mostrar tela de Alice' });
    expect(button.getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(button);
    expect(onToggle).toHaveBeenCalledWith('peer-1');
  });

  it('shows paused-by-me suffix for the local user stream', () => {
    render(
      <ParticipantChip
        id="peer-2"
        name="Bob"
        hasStream
        streaming
        hidden={false}
        pausedByMe
        onToggle={vi.fn()}
      />,
    );
    expect(screen.getByText(/Bob · vídeo pausado p\/ ele/)).toBeTruthy();
  });
});
