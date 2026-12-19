import './styles.css';
import { ViewerApp, type BakuViewerInspection } from './app';

function renderFatal(reason: unknown): void {
  const message = reason instanceof Error ? reason.message : String(reason);
  const statusLabel = document.getElementById('status-label');
  const statusPill = document.getElementById('status-pill');
  const stateHost = document.getElementById('stage-state');
  const app = document.getElementById('app');
  if (app) {
    app.dataset.status = 'error';
    app.dataset.modelState = 'error';
  }
  if (statusPill) {
    statusPill.dataset.tone = 'error';
  }
  if (statusLabel) {
    statusLabel.textContent = 'Unavailable';
  }
  if (stateHost) {
    stateHost.hidden = false;
    stateHost.replaceChildren();
    const card = document.createElement('div');
    card.className = 'state-card';
    const eyebrow = document.createElement('span');
    eyebrow.className = 'eyebrow';
    eyebrow.textContent = 'Startup error';
    const title = document.createElement('h2');
    title.className = 'state-title';
    title.textContent = 'Viewer could not start';
    const copy = document.createElement('p');
    copy.className = 'state-copy';
    copy.textContent = 'This browser could not create the WebGL 3D context or read its own bundle.';
    const detail = document.createElement('div');
    detail.className = 'state-detail state-detail--error';
    detail.textContent = message;
    card.append(eyebrow, title, copy, detail);
    stateHost.append(card);
  }
}

try {
  const app = new ViewerApp();
  const inspection: BakuViewerInspection = Object.freeze({
    version: app.version,
    getSnapshot: () => app.getSnapshot(),
  });
  window.__bakuViewer = inspection;
} catch (reason) {
  console.error(reason);
  renderFatal(reason);
}
