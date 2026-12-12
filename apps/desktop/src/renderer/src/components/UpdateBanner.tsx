import type { UpdateStatus } from '../../../main/updater';
import {
  clampPercent,
  formatTransferProgress,
  shouldShowUpdateBanner,
} from './updateFormat';

interface UpdateBannerProps {
  status: UpdateStatus;
  currentVersion: string;
  installing: boolean;
  onInstall: () => void;
  onRetry: () => void;
  onOpenReleases: () => void;
  onDismiss: () => void;
}

export function UpdateBanner({
  status,
  currentVersion,
  installing,
  onInstall,
  onRetry,
  onOpenReleases,
  onDismiss,
}: UpdateBannerProps) {
  if (!shouldShowUpdateBanner(status)) return null;

  if (status.state === 'available') {
    return (
      <div className="update-banner">
        <div className="update-banner-row">
          <span>
            Nova versão <strong>v{status.version}</strong> disponível! Iniciando download...
          </span>
          <div className="update-banner-actions">
            <button type="button" className="btn btn-secondary btn-sm" onClick={onOpenReleases}>
              Baixar manualmente
            </button>
          </div>
        </div>
        <div
          className="update-progress-track"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
        >
          <div className="update-progress-fill indeterminate" />
        </div>
      </div>
    );
  }

  if (status.state === 'downloading') {
    const percent = clampPercent(status.percent);
    const transferDetail = formatTransferProgress(status);

    return (
      <div className="update-banner">
        <div className="update-banner-row">
          <span>
            Nova versão{status.version ? ` v${status.version}` : ''} disponível — baixando
            atualização...
          </span>
          <div className="update-banner-meta">
            {transferDetail && <span>{transferDetail}</span>}
            <strong>{percent}%</strong>
          </div>
        </div>
        <div
          className="update-progress-track"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
        >
          <div className="update-progress-fill" style={{ width: `${percent}%` }} />
        </div>
      </div>
    );
  }

  if (status.state === 'downloaded') {
    return (
      <div className="update-banner ready">
        <div className="update-banner-row">
          <span>
            Nova versão <strong>v{status.version}</strong> pronta! Reinicie para atualizar e não
            ficar para trás.
          </span>
          <div className="update-banner-actions">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={installing}
              onClick={onInstall}
            >
              {installing ? 'Reiniciando...' : 'Reiniciar e Atualizar'}
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (status.state === 'checking') {
    return (
      <div className="update-banner">
        <div className="update-banner-row">
          <span>Verificando atualizações...</span>
        </div>
      </div>
    );
  }

  if (status.state === 'not-available') {
    return (
      <div className="update-banner">
        <div className="update-banner-row">
          <span>
            Você já está na versão mais recente
            {currentVersion ? ` (v${currentVersion})` : ''}.
          </span>
          <div className="update-banner-actions">
            <button type="button" className="btn btn-secondary btn-sm" onClick={onDismiss}>
              Fechar
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (status.state === 'error') {
    return (
      <div className="update-banner error">
        <div className="update-banner-row">
          <span>
            {status.version
              ? `Nova versão v${status.version} disponível, mas falhou ao baixar: ${status.message}`
              : `Erro ao verificar atualizações: ${status.message}`}
          </span>
          <div className="update-banner-actions">
            <button type="button" className="btn btn-secondary btn-sm" onClick={onRetry}>
              Tentar novamente
            </button>
            <button type="button" className="btn btn-secondary btn-sm" onClick={onOpenReleases}>
              Baixar manualmente
            </button>
            {!status.version && (
              <button type="button" className="btn btn-secondary btn-sm" onClick={onDismiss}>
                Fechar
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }

  return null;
}
