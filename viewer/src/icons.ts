const wrap = (body: string): string =>
  `<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${body}</svg>`;

export const icons = {
  first: wrap('<path d="M5 5v14M19 5 8 12l11 7z"/>'),
  previous: wrap('<path d="m15 5-7 7 7 7"/>'),
  play: wrap('<path d="M7 4v16l13-8z" fill="currentColor"/>'),
  pause: wrap('<path d="M8 5v14M16 5v14" stroke-width="4"/>'),
  next: wrap('<path d="m9 5 7 7-7 7"/>'),
  last: wrap('<path d="M19 5v14M5 5l11 7-11 7z"/>'),
  dimensions: wrap(
    '<path d="M4 7.5 12 3l8 4.5v9L12 21l-8-4.5z"/><path d="M12 12 20 7.5M12 12 4 7.5M12 12v9"/><path d="M15.8 4.8v5.4"/>',
  ),
  wireframe: wrap(
    '<path d="m12 2.8 8 4.6v9.2l-8 4.6-8-4.6V7.4z"/><path d="M4 7.4l8 4.6 8-4.6M12 12v9.2"/><path d="M8 5.1v9.2M16 5.1v9.2M4 11.8l8-4.6 8 4.6" opacity=".55"/>',
  ),
  reference: wrap(
    '<rect x="8" y="3" width="12" height="12" rx="2.2"/><path d="M16 19.2a2 2 0 0 1-2 1.8H6a2 2 0 0 1-2-2v-8a2 2 0 0 1 1.8-2"/><path d="M11 9h6v6h-6z"/>',
  ),
  ortho: wrap(
    '<path d="M4 5.5 12 2l8 3.5v10L12 19l-8-3.5z"/><path d="M4 5.5 12 9l8-3.5M12 9v10"/><path d="M18.5 17.5h3v3h-3zM2.5 17.5h3v3h-3z" opacity=".8"/>',
  ),
  fit: wrap(
    '<path d="M8.5 4H5.8A1.8 1.8 0 0 0 4 5.8v2.7M15.5 4h2.7A1.8 1.8 0 0 1 20 5.8v2.7M8.5 20H5.8A1.8 1.8 0 0 1 4 18.2v-2.7M15.5 20h2.7a1.8 1.8 0 0 0 1.8-1.8v-2.7"/><path d="m9.2 9.2 2.8-1.5 2.8 1.5v3L12 13.7l-2.8-1.5zM9.2 9.2l2.8 1.5 2.8-1.5M12 10.7v3"/>',
  ),
  focus: wrap(
    '<circle cx="12" cy="12" r="5.2"/><circle cx="12" cy="12" r="1.3" fill="currentColor" stroke="none"/><path d="M12 3v4M12 17v4M3 12h4M17 12h4"/>',
  ),
  copy: wrap(
    '<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5V6.6a1.6 1.6 0 0 0-1.6-1.6H6.6A1.6 1.6 0 0 0 5 6.6v7.3a1.6 1.6 0 0 0 1.6 1.6h1.9"/>',
  ),
  check: wrap('<path d="m5 12.5 4.3 4.3L19 6.8"/>'),
  chevronRight: wrap('<path d="m9 6 6 6-6 6"/>'),
  cube: wrap(
    '<path d="m12 3 7.5 4.3v8.9L12 21l-7.5-4.8V7.3z"/><path d="M4.5 7.3 12 11.7l7.5-4.4M12 11.7V21"/>',
  ),
  group: wrap(
    '<path d="M4 7.5a2 2 0 0 1 2-2h4l2 2h6a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z"/>',
  ),
  close: wrap('<path d="m6 6 12 12M18 6 6 18"/>'),
  refresh: wrap(
    '<path d="M20 7v5h-5"/><path d="M18.3 16.5A8 8 0 1 1 20 12"/><path d="M20 12h-5" opacity=".45"/>',
  ),
  image: wrap(
    '<rect x="3.5" y="4.5" width="17" height="15" rx="2.2"/><circle cx="8.6" cy="9.4" r="1.4"/><path d="m4.5 17 4.7-4.4 3.3 3 2.5-2.3 4.5 4"/>',
  ),
  compare: wrap(
    '<rect x="3.5" y="4.5" width="7" height="15" rx="1.8"/><rect x="13.5" y="4.5" width="7" height="15" rx="1.8"/><path d="M7 8.5h0M17 8.5h0" stroke-width="2.4"/>',
  ),
  overlay: wrap(
    '<rect x="4" y="4" width="11" height="11" rx="2"/><rect x="9" y="9" width="11" height="11" rx="2" fill="var(--surface, #151b19)"/><path d="M12.5 14.5h4v4h-4z" opacity=".6"/>',
  ),
  difference: wrap(
    '<circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor" opacity=".75"/><path d="M12 8v8" opacity=".45"/>',
  ),
  alert: wrap(
    '<path d="M10.3 4.6 2.9 17.2A2 2 0 0 0 4.6 20h14.8a2 2 0 0 0 1.7-2.8L13.7 4.6a2 2 0 0 0-3.4 0z"/><path d="M12 9v4.5M12 16.8v.1"/>',
  ),
  reconnect: wrap(
    '<path d="M4.2 9.2A8.2 8.2 0 0 1 19 7.4l1.3 2.2"/><path d="M20.3 5v4.6h-4.6"/><path d="M19.8 14.8A8.2 8.2 0 0 1 5 16.6l-1.3-2.2"/><path d="M3.7 19v-4.6h4.6"/><path d="m9.5 10.2 5.5 3.8-5.5 3.8z" fill="currentColor" stroke="none" opacity=".55"/>',
  ),
  empty: wrap(
    '<path d="m12 3 8 4.5v9L12 21l-8-4.5v-9z"/><path d="M4 7.5 12 12l8-4.5M12 12v9"/><path d="M8.2 5.1 16 9.6" stroke-dasharray="1.5 2.2" opacity=".65"/>',
  ),
  info: wrap('<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 7.8v.1"/>'),
  arrowRight: wrap('<path d="M4.5 12h14M13 6.5l5.5 5.5-5.5 5.5"/>'),
  axis: wrap('<path d="M5 19V5l6 2M5 19h14"/><path d="m15 15 4 4-4 4" opacity=".55"/>'),
  camera: wrap(
    '<path d="M4 8.5h3l1.3-2h7.4L17 8.5h3v10H4z"/><circle cx="12" cy="13.3" r="3.1"/>',
  ),
} as const;

export type IconName = keyof typeof icons;

const LOGO_SVG = `<svg viewBox="0 0 32 32" fill="none" aria-hidden="true" focusable="false">
  <path d="M16 3.5 27 9.9v12.2L16 28.5 5 22.1V9.9z" fill="#17110e" fill-opacity=".94"/>
  <path d="M16 8.2 22.8 12v8L16 23.8 9.2 20v-8z" stroke="#ffd9c6" stroke-width="1.45" stroke-linejoin="round"/>
  <path d="m9.2 12 6.8 3.9 6.8-3.9M16 15.9v7.9" stroke="#ffd9c6" stroke-width="1.45" stroke-linejoin="round"/>
  <path d="M16 8.2V3.5L27 9.9l-4.2 2.3z" fill="#ffd9c6" fill-opacity=".92"/>
</svg>`;

export function logoMarkup(): string {
  return LOGO_SVG;
}

export function iconMarkup(name: IconName, className = ''): string {
  if (!className) {
    return icons[name];
  }
  return icons[name].replace('class="icon"', `class="icon ${className}"`);
}
