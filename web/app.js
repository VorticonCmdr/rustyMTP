import init, { WebMtpClient, webusb_supported } from './pkg/rusty_mtp_web.js';

const MAX_BROWSER_RAM_BYTES = 512 * 1024 * 1024;

const STORAGE_KEYS = {
  theme: 'rustymtp.web.theme',
  density: 'rustymtp.web.density',
  view: 'rustymtp.web.view',
  sidebar: 'rustymtp.web.sidebar',
};

const state = {
  client: null,
  connected: false,
  deviceSummary: null,
  storages: [],
  storageId: null,
  path: [], // [{ handle: number | null, name: string }]
  history: [],
  historyIdx: -1,
  entries: [],
  selectedHandle: null,
  filter: '',
  sortKey: 'name',
  sortAsc: true,
  view: localStorage.getItem(STORAGE_KEYS.view) || 'list',
  density: localStorage.getItem(STORAGE_KEYS.density) || 'compact',
  theme: localStorage.getItem(STORAGE_KEYS.theme) || 'auto',
  sidebarOpen: localStorage.getItem(STORAGE_KEYS.sidebar) !== 'false',
  busy: false,
  promptResolve: null,
};

const $ = (id) => document.getElementById(id);

const els = {
  btnConnectUsb: $('btn-connect-usb'),
  btnConnectMock: $('btn-connect-mock'),
  btnDisconnect: $('btn-disconnect'),
  btnSidebar: $('btn-sidebar'),
  btnViewList: $('btn-view-list'),
  btnViewGrid: $('btn-view-grid'),
  selectDensity: $('select-density'),
  btnTheme: $('btn-theme'),
  webusbBanner: $('webusb-banner'),
  btnCloseWebusbBanner: $('btn-close-webusb-banner'),
  errorBanner: $('error-banner'),
  errorText: $('error-text'),
  btnCloseError: $('btn-close-error'),
  sidebar: $('sidebar'),
  storageBar: $('storage-bar'),
  deviceLabel: $('device-label'),
  storagePills: $('storage-pills'),
  capacityFill: $('capacity-fill'),
  capacityText: $('capacity-text'),
  btnBack: $('btn-back'),
  btnUp: $('btn-up'),
  breadcrumbs: $('breadcrumbs'),
  filterInput: $('filter-input'),
  filePicker: $('file-picker'),
  btnUpload: $('btn-upload'),
  btnNewFolder: $('btn-new-folder'),
  btnRefresh: $('btn-refresh'),
  paneContent: $('pane-content'),
  emptyWelcome: $('empty-welcome'),
  btnWelcomeUsb: $('btn-welcome-usb'),
  btnWelcomeMock: $('btn-welcome-mock'),
  listView: $('list-view'),
  listRows: $('list-rows'),
  gridView: $('grid-view'),
  emptyFolder: $('empty-folder'),
  dropOverlay: $('drop-overlay'),
  transferStrip: $('transfer-strip'),
  transferLabel: $('transfer-label'),
  transferStats: $('transfer-stats'),
  transferBarFill: $('transfer-bar-fill'),
  btnCancelTransfer: $('btn-cancel-transfer'),
  statusLeft: $('status-left'),
  statusRight: $('status-right'),
  contextMenu: $('context-menu'),
  promptBackdrop: $('prompt-backdrop'),
  promptForm: $('prompt-form'),
  promptTitle: $('prompt-title'),
  promptInput: $('prompt-input'),
  promptCancel: $('prompt-cancel'),
};

function middleTruncate(name, maxLen = 44) {
  if (!name || name.length <= maxLen) return name;
  const keep = Math.floor((maxLen - 1) / 2);
  return `${name.slice(0, keep)}…${name.slice(name.length - keep)}`;
}

function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let val = bytes / 1024;
  let u = 0;
  while (val >= 1024 && u < units.length - 1) {
    val /= 1024;
    u++;
  }
  return `${val >= 100 ? val.toFixed(0) : val.toFixed(1)} ${units[u]}`;
}

function formatMtpDate(raw) {
  if (!raw || raw.length < 15) return '—';
  const y = raw.slice(0, 4);
  const m = raw.slice(4, 6);
  const d = raw.slice(6, 8);
  const hh = raw.slice(9, 11);
  const mm = raw.slice(11, 13);
  return `${y}-${m}-${d} ${hh}:${mm}`;
}

function toMtpTimestamp(ms) {
  const dt = new Date(ms || Date.now());
  const pad = (n) => String(n).padStart(2, '0');
  return `${dt.getFullYear()}${pad(dt.getMonth() + 1)}${pad(dt.getDate())}T${pad(dt.getHours())}${pad(dt.getMinutes())}${pad(dt.getSeconds())}`;
}

function entryIcon(entry) {
  if (entry.isFolder) return '📁';
  switch (entry.kind) {
    case 'Image': return '🖼';
    case 'Video': return '🎬';
    case 'Audio': return '🎵';
    case 'Document': return '📄';
    case 'Archive': return '🗜';
    case 'Android App': return '📦';
    case 'Code': return '🧩';
    default: return '📃';
  }
}

function applyTheme(theme) {
  state.theme = theme;
  localStorage.setItem(STORAGE_KEYS.theme, theme);
  document.documentElement.setAttribute('data-theme', theme);
  const labels = { auto: '◐ Auto', light: '☀ Light', dark: '☾ Dark' };
  els.btnTheme.textContent = labels[theme] || labels.auto;
}

function applyDensity(density) {
  state.density = density;
  localStorage.setItem(STORAGE_KEYS.density, density);
  document.documentElement.setAttribute('data-density', density);
  els.selectDensity.value = density;
}

function applySidebar(open) {
  state.sidebarOpen = open;
  localStorage.setItem(STORAGE_KEYS.sidebar, String(open));
  els.sidebar.classList.toggle('hidden', !open);
  els.btnSidebar.classList.toggle('active', open);
}

function applyView(view) {
  state.view = view;
  localStorage.setItem(STORAGE_KEYS.view, view);
  els.btnViewList.classList.toggle('active', view === 'list');
  els.btnViewGrid.classList.toggle('active', view === 'grid');
  renderEntries();
}

function setStatus(left, right) {
  if (left !== undefined) els.statusLeft.textContent = left;
  if (right !== undefined) els.statusRight.textContent = right;
}

function showError(message) {
  const msg = String(message || 'Unknown error');
  els.errorText.textContent = '';
  const mainSpan = document.createElement('span');
  mainSpan.textContent = msg;
  els.errorText.appendChild(mainSpan);
  if (/busy|claim|access|permission/i.test(msg)) {
    const hint = document.createElement('code');
    hint.textContent = 'killall ptpcamerad';
    const note = document.createElement('span');
    note.textContent = ' Tip: Close Image Capture / Photos on macOS or run ';
    els.errorText.appendChild(note);
    els.errorText.appendChild(hint);
  }
  els.errorBanner.classList.remove('hidden');
}

function clearError() {
  els.errorBanner.classList.add('hidden');
}

function currentParentHandle() {
  if (!state.path.length) return null;
  return state.path[state.path.length - 1].handle;
}

function updateToolbarControls() {
  const on = state.connected;
  els.btnDisconnect.classList.toggle('hidden', !on);
  els.storageBar.classList.toggle('hidden', !on);
  els.filterInput.disabled = !on;
  els.btnUpload.disabled = !on || state.busy;
  els.btnNewFolder.disabled = !on || state.busy;
  els.btnRefresh.disabled = !on || state.busy;
  els.btnUp.disabled = !on || state.path.length === 0 || state.busy;
  els.btnBack.disabled = !on || state.historyIdx <= 0 || state.busy;
}

function renderStorages() {
  if (!state.connected || !state.deviceSummary) return;
  const { manufacturer, model, isMock } = state.deviceSummary;
  const tag = isMock ? ' [Mock]' : ' [WebUSB]';
  els.deviceLabel.textContent = `${manufacturer} ${model}`.trim() + tag;
  els.storagePills.textContent = '';

  for (const s of state.storages) {
    const pill = document.createElement('button');
    pill.type = 'button';
    pill.className = `storage-pill${s.storageId === state.storageId ? ' active' : ''}`;
    pill.textContent = s.description || s.volumeLabel || `Storage 0x${s.storageId.toString(16)}`;
    pill.addEventListener('click', () => {
      if (s.storageId !== state.storageId) {
        selectStorage(s.storageId);
      }
    });
    els.storagePills.appendChild(pill);
  }

  const active = state.storages.find((s) => s.storageId === state.storageId);
  if (active && active.maxCapacity > 0) {
    const used = Math.max(0, active.maxCapacity - active.freeSpaceBytes);
    const pct = Math.min(100, Math.round((used / active.maxCapacity) * 100));
    els.capacityFill.style.width = `${pct}%`;
    els.capacityText.textContent = `${formatBytes(active.freeSpaceBytes)} free of ${formatBytes(active.maxCapacity)}`;
  } else {
    els.capacityFill.style.width = '0%';
    els.capacityText.textContent = '';
  }
}

function renderBreadcrumbs() {
  els.breadcrumbs.textContent = '';
  if (!state.connected) {
    const span = document.createElement('span');
    span.className = 'crumb-muted';
    span.textContent = 'Not connected';
    els.breadcrumbs.appendChild(span);
    return;
  }

  const active = state.storages.find((s) => s.storageId === state.storageId);
  const rootLabel = active ? (active.volumeLabel || active.description || 'Device') : 'Device';

  const rootBtn = document.createElement('button');
  rootBtn.type = 'button';
  rootBtn.className = `crumb-btn${state.path.length === 0 ? ' current' : ''}`;
  rootBtn.textContent = rootLabel;
  rootBtn.addEventListener('click', () => navigateToPath([], true));
  els.breadcrumbs.appendChild(rootBtn);

  state.path.forEach((seg, idx) => {
    const sep = document.createElement('span');
    sep.className = 'crumb-sep';
    sep.textContent = '/';
    els.breadcrumbs.appendChild(sep);

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `crumb-btn${idx === state.path.length - 1 ? ' current' : ''}`;
    btn.textContent = seg.name;
    btn.addEventListener('click', () => navigateToPath(state.path.slice(0, idx + 1), true));
    els.breadcrumbs.appendChild(btn);
  });

  const joined = state.path.map((p) => p.name).join('/');
  document.querySelectorAll('.place-btn').forEach((btn) => {
    const target = btn.getAttribute('data-place') || '';
    btn.classList.toggle('active', state.connected && joined === target);
  });
}

function visibleEntries() {
  const q = state.filter.trim().toLowerCase();
  let list = q
    ? state.entries.filter((e) => e.name.toLowerCase().includes(q))
    : [...state.entries];

  const dir = state.sortAsc ? 1 : -1;
  list.sort((a, b) => {
    if (a.isFolder !== b.isFolder) return a.isFolder ? -1 : 1;
    switch (state.sortKey) {
      case 'size':
        return (a.size - b.size) * dir || a.name.localeCompare(b.name);
      case 'modified':
        return String(a.dateModified || '').localeCompare(String(b.dateModified || '')) * dir;
      case 'kind':
        return a.kind.localeCompare(b.kind) * dir || a.name.localeCompare(b.name);
      default:
        return a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }) * dir;
    }
  });
  return list;
}

function renderEntries() {
  if (!state.connected) {
    els.emptyWelcome.classList.remove('hidden');
    els.listView.classList.add('hidden');
    els.gridView.classList.add('hidden');
    els.emptyFolder.classList.add('hidden');
    return;
  }

  els.emptyWelcome.classList.add('hidden');
  const items = visibleEntries();

  if (items.length === 0) {
    els.listView.classList.add('hidden');
    els.gridView.classList.add('hidden');
    els.emptyFolder.classList.remove('hidden');
    setStatus(`0 items${state.filter ? ` (filtered from ${state.entries.length})` : ''}`);
    return;
  }

  els.emptyFolder.classList.add('hidden');
  if (state.view === 'grid') {
    els.listView.classList.add('hidden');
    els.gridView.classList.remove('hidden');
    renderGrid(items);
  } else {
    els.gridView.classList.add('hidden');
    els.listView.classList.remove('hidden');
    renderList(items);
  }

  const folders = items.filter((i) => i.isFolder).length;
  const files = items.length - folders;
  setStatus(`${items.length} items (${folders} folders, ${files} files)`);
}

function renderList(items) {
  els.listRows.textContent = '';
  for (const entry of items) {
    const row = document.createElement('div');
    row.className = `list-row${entry.handle === state.selectedHandle ? ' selected' : ''}`;
    row.setAttribute('role', 'listitem');
    row.dataset.handle = String(entry.handle);

    const nameCell = document.createElement('div');
    nameCell.className = 'cell cell-name';
    nameCell.title = entry.name;

    const icon = document.createElement('span');
    icon.className = 'entry-icon';
    icon.textContent = entryIcon(entry);

    const text = document.createElement('span');
    text.className = 'entry-name-text';
    text.textContent = middleTruncate(entry.name, 52);

    nameCell.appendChild(icon);
    nameCell.appendChild(text);

    const sizeCell = document.createElement('div');
    sizeCell.className = 'cell cell-num';
    sizeCell.textContent = entry.isFolder ? '—' : formatBytes(entry.size);

    const dateCell = document.createElement('div');
    dateCell.className = 'cell cell-muted';
    dateCell.textContent = formatMtpDate(entry.dateModified || entry.dateCreated);

    const kindCell = document.createElement('div');
    kindCell.className = 'cell cell-muted';
    kindCell.textContent = entry.kind;

    const actionsCell = document.createElement('div');
    actionsCell.className = 'cell-actions';
    if (!entry.isFolder) {
      const dlBtn = document.createElement('button');
      dlBtn.type = 'button';
      dlBtn.className = 'mini-btn';
      dlBtn.textContent = 'Save';
      dlBtn.addEventListener('click', (ev) => {
        ev.stopPropagation();
        downloadEntry(entry);
      });
      actionsCell.appendChild(dlBtn);
    } else {
      const openBtn = document.createElement('button');
      openBtn.type = 'button';
      openBtn.className = 'mini-btn';
      openBtn.textContent = 'Open';
      openBtn.addEventListener('click', (ev) => {
        ev.stopPropagation();
        openEntry(entry);
      });
      actionsCell.appendChild(openBtn);
    }

    row.appendChild(nameCell);
    row.appendChild(sizeCell);
    row.appendChild(dateCell);
    row.appendChild(kindCell);
    row.appendChild(actionsCell);

    row.addEventListener('click', () => {
      state.selectedHandle = entry.handle;
      renderEntries();
    });
    row.addEventListener('dblclick', () => openEntry(entry));
    row.addEventListener('contextmenu', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      state.selectedHandle = entry.handle;
      renderEntries();
      showContextMenu(ev.clientX, ev.clientY, entry);
    });

    els.listRows.appendChild(row);
  }
}

function renderGrid(items) {
  els.gridView.textContent = '';
  for (const entry of items) {
    const tile = document.createElement('div');
    tile.className = `grid-tile${entry.handle === state.selectedHandle ? ' selected' : ''}`;
    tile.title = entry.name;

    const icon = document.createElement('div');
    icon.className = 'grid-icon';
    icon.textContent = entryIcon(entry);

    const name = document.createElement('div');
    name.className = 'grid-name';
    name.textContent = middleTruncate(entry.name, 22);

    const meta = document.createElement('div');
    meta.className = 'grid-meta';
    meta.textContent = entry.isFolder ? 'Folder' : formatBytes(entry.size);

    tile.appendChild(icon);
    tile.appendChild(name);
    tile.appendChild(meta);

    tile.addEventListener('click', () => {
      state.selectedHandle = entry.handle;
      renderEntries();
    });
    tile.addEventListener('dblclick', () => openEntry(entry));
    tile.addEventListener('contextmenu', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      state.selectedHandle = entry.handle;
      renderEntries();
      showContextMenu(ev.clientX, ev.clientY, entry);
    });

    els.gridView.appendChild(tile);
  }
}

function hideContextMenu() {
  els.contextMenu.classList.add('hidden');
  els.contextMenu.textContent = '';
}

function showContextMenu(x, y, entry) {
  hideContextMenu();
  const addItem = (label, onClick, danger = false) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `ctx-item${danger ? ' danger' : ''}`;
    btn.textContent = label;
    btn.addEventListener('click', () => {
      hideContextMenu();
      onClick();
    });
    els.contextMenu.appendChild(btn);
  };
  const addSep = () => {
    const sep = document.createElement('div');
    sep.className = 'ctx-sep';
    els.contextMenu.appendChild(sep);
  };

  if (entry) {
    addItem(entry.isFolder ? 'Open Folder' : 'Download File', () => openEntry(entry));
    addItem('Rename…', () => renameEntry(entry));
    addItem('Delete', () => deleteEntry(entry), true);
    addSep();
  }
  addItem('Upload Files…', () => els.filePicker.click());
  addItem('New Folder…', () => createFolderPrompt());
  addItem('Refresh', () => refreshCurrentDir());

  els.contextMenu.classList.remove('hidden');
  const rect = els.contextMenu.getBoundingClientRect();
  const left = Math.min(x, window.innerWidth - rect.width - 8);
  const top = Math.min(y, window.innerHeight - rect.height - 8);
  els.contextMenu.style.left = `${Math.max(8, left)}px`;
  els.contextMenu.style.top = `${Math.max(8, top)}px`;
}

function askPrompt(title, defaultValue = '') {
  return new Promise((resolve) => {
    state.promptResolve = resolve;
    els.promptTitle.textContent = title;
    els.promptInput.value = defaultValue;
    els.promptBackdrop.classList.remove('hidden');
    els.promptInput.focus();
    const dot = defaultValue.lastIndexOf('.');
    if (dot > 0) {
      els.promptInput.setSelectionRange(0, dot);
    } else {
      els.promptInput.select();
    }
  });
}

function closePrompt(value) {
  els.promptBackdrop.classList.add('hidden');
  if (state.promptResolve) {
    const r = state.promptResolve;
    state.promptResolve = null;
    r(value);
  }
}

async function connect(mode) {
  if (!state.client || state.busy) return;
  clearError();
  state.busy = true;
  updateToolbarControls();
  setStatus(mode === 'usb' ? 'Waiting for WebUSB device picker…' : 'Starting mock Android device…');

  try {
    const json = mode === 'usb'
      ? await state.client.connect_usb()
      : await state.client.connect_mock();
    const summary = JSON.parse(json);
    if (!summary) {
      setStatus('Connection cancelled');
      return;
    }

    state.connected = true;
    state.deviceSummary = summary;
    state.storages = summary.storages || [];
    state.storageId = state.storages[0]?.storageId ?? null;
    state.path = [];
    state.history = [{ storageId: state.storageId, path: [] }];
    state.historyIdx = 0;
    state.filter = '';
    els.filterInput.value = '';
    state.selectedHandle = null;

    renderStorages();
    renderBreadcrumbs();
    await refreshCurrentDir();
  } catch (err) {
    showError(err);
    setStatus('Connection failed');
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

async function disconnect() {
  if (!state.client) return;
  try {
    await state.client.disconnect();
  } catch (err) {
    showError(err);
  }
  state.connected = false;
  state.deviceSummary = null;
  state.storages = [];
  state.storageId = null;
  state.path = [];
  state.entries = [];
  state.selectedHandle = null;
  renderBreadcrumbs();
  renderEntries();
  updateToolbarControls();
  setStatus('Disconnected');
}

async function selectStorage(storageId) {
  if (!state.connected || state.busy) return;
  state.storageId = storageId;
  await navigateToPath([], true);
  renderStorages();
}

async function navigateToPath(newPath, recordHistory) {
  if (!state.connected || state.busy) return;
  state.path = newPath.map((p) => ({ ...p }));
  state.selectedHandle = null;
  if (recordHistory) {
    state.history = state.history.slice(0, state.historyIdx + 1);
    state.history.push({ storageId: state.storageId, path: state.path.map((p) => ({ ...p })) });
    state.historyIdx = state.history.length - 1;
  }
  renderBreadcrumbs();
  updateToolbarControls();
  await refreshCurrentDir();
}

async function goBack() {
  if (!state.connected || state.busy || state.historyIdx <= 0) return;
  state.historyIdx -= 1;
  const target = state.history[state.historyIdx];
  state.storageId = target.storageId;
  renderStorages();
  await navigateToPath(target.path, false);
}

async function goUp() {
  if (!state.connected || state.busy || !state.path.length) return;
  await navigateToPath(state.path.slice(0, -1), true);
}

async function refreshDirInternal() {
  if (!state.connected || state.storageId == null) return;
  clearError();
  setStatus('Listing directory…');
  try {
    const json = await state.client.list_dir(state.storageId, currentParentHandle());
    state.entries = JSON.parse(json) || [];
    renderEntries();
  } catch (err) {
    showError(err);
    setStatus('Directory listing failed');
  }
}

async function refreshCurrentDir() {
  if (!state.connected || state.storageId == null || state.busy) return;
  state.busy = true;
  updateToolbarControls();
  try {
    await refreshDirInternal();
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

async function navigatePlace(placePath) {
  if (!state.connected || state.storageId == null || state.busy) return;
  if (!placePath) {
    await navigateToPath([], true);
    return;
  }
  const parts = placePath.split('/').filter(Boolean);
  let parent = null;
  const built = [];
  state.busy = true;
  updateToolbarControls();
  try {
    for (const part of parts) {
      const json = await state.client.list_dir(state.storageId, parent);
      const children = JSON.parse(json) || [];
      const found = children.find(
        (c) => c.isFolder && c.name.toLowerCase() === part.toLowerCase()
      );
      if (!found) {
        showError(`Folder "${placePath}" does not exist on this storage.`);
        return;
      }
      built.push({ handle: found.handle, name: found.name });
      parent = found.handle;
    }
    state.path = built;
    state.selectedHandle = null;
    state.history = state.history.slice(0, state.historyIdx + 1);
    state.history.push({ storageId: state.storageId, path: state.path.map((p) => ({ ...p })) });
    state.historyIdx = state.history.length - 1;
    renderBreadcrumbs();
    await refreshDirInternal();
  } catch (err) {
    showError(err);
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

function showTransfer(label) {
  els.transferLabel.textContent = label;
  els.transferStats.textContent = '0%';
  els.transferBarFill.style.width = '0%';
  els.transferStrip.classList.remove('hidden');
}

function hideTransfer() {
  els.transferStrip.classList.add('hidden');
}

async function openEntry(entry) {
  if (!state.connected || state.busy) return;
  if (entry.isFolder) {
    await navigateToPath([...state.path, { handle: entry.handle, name: entry.name }], true);
  } else {
    await downloadEntry(entry);
  }
}

async function downloadEntry(entry) {
  if (!state.connected || state.busy) return;
  if (entry.size > MAX_BROWSER_RAM_BYTES) {
    showError(
      `Cannot download "${entry.name}" (${formatBytes(entry.size)}) in the browser: WASM buffers files in memory (512 MB limit). Use the native rustyMTP desktop app for large files.`
    );
    return;
  }
  clearError();
  state.busy = true;
  updateToolbarControls();
  const startedAt = performance.now();
  showTransfer(`Downloading ${entry.name}`);

  try {
    const bytes = await state.client.download_file(entry.handle, entry.size, (done, total) => {
      const pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
      const elapsed = Math.max(0.05, (performance.now() - startedAt) / 1000);
      const speed = formatBytes(Math.round(done / elapsed)) + '/s';
      els.transferBarFill.style.width = `${pct}%`;
      els.transferStats.textContent = `${formatBytes(done)} / ${formatBytes(total)} (${pct}% · ${speed})`;
    });

    const blob = new Blob([bytes], { type: 'application/octet-stream' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = entry.name;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    setStatus(`Downloaded ${entry.name} (${formatBytes(bytes.byteLength)})`);
  } catch (err) {
    showError(err);
    setStatus('Download interrupted');
  } finally {
    hideTransfer();
    state.busy = false;
    updateToolbarControls();
  }
}

async function uploadFiles(fileList) {
  const files = Array.from(fileList || []);
  if (!files.length || !state.connected || state.storageId == null || state.busy) return;
  clearError();
  state.busy = true;
  updateToolbarControls();

  let uploadedCount = 0;
  try {
    for (const file of files) {
      if (file.size > MAX_BROWSER_RAM_BYTES) {
        showError(
          `Cannot upload "${file.name}" (${formatBytes(file.size)}) in the browser: WASM buffers files in memory (512 MB limit). Use the native rustyMTP desktop app for large files.`
        );
        continue;
      }
      const startedAt = performance.now();
      showTransfer(`Uploading ${file.name}`);
      const buf = new Uint8Array(await file.arrayBuffer());
      const mtime = toMtpTimestamp(file.lastModified);
      await state.client.upload_file(
        state.storageId,
        currentParentHandle(),
        file.name,
        buf,
        mtime,
        (done, total) => {
          const pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 100;
          const elapsed = Math.max(0.05, (performance.now() - startedAt) / 1000);
          const speed = formatBytes(Math.round(done / elapsed)) + '/s';
          els.transferBarFill.style.width = `${pct}%`;
          els.transferStats.textContent = `${formatBytes(done)} / ${formatBytes(total)} (${pct}% · ${speed})`;
        }
      );
      uploadedCount += 1;
    }
    await refreshDirInternal();
    setStatus(`Uploaded ${uploadedCount} file(s)`);
  } catch (err) {
    showError(err);
    if (uploadedCount > 0) await refreshDirInternal();
  } finally {
    hideTransfer();
    state.busy = false;
    updateToolbarControls();
  }
}

async function createFolderPrompt() {
  if (!state.connected || state.storageId == null || state.busy) return;
  const name = await askPrompt('New Folder Name', 'New Folder');
  if (!name || !name.trim() || state.busy) return;
  state.busy = true;
  updateToolbarControls();
  try {
    await state.client.create_folder(state.storageId, currentParentHandle(), name.trim());
    await refreshDirInternal();
  } catch (err) {
    showError(err);
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

async function renameEntry(entry) {
  if (!state.connected || state.busy) return;
  const next = await askPrompt(`Rename "${entry.name}"`, entry.name);
  if (!next || !next.trim() || next.trim() === entry.name || state.busy) return;
  state.busy = true;
  updateToolbarControls();
  try {
    await state.client.rename(entry.handle, next.trim());
    await refreshDirInternal();
  } catch (err) {
    showError(err);
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

async function deleteEntry(entry) {
  if (!state.connected || state.busy) return;
  if (!window.confirm(`Delete "${entry.name}" from the device?`)) return;
  if (state.busy) return;
  state.busy = true;
  updateToolbarControls();
  try {
    await state.client.delete(entry.handle);
    if (state.selectedHandle === entry.handle) state.selectedHandle = null;
    await refreshDirInternal();
  } catch (err) {
    showError(err);
  } finally {
    state.busy = false;
    updateToolbarControls();
  }
}

function selectedEntry() {
  return state.entries.find((e) => e.handle === state.selectedHandle) || null;
}

function wireEvents() {
  els.btnConnectUsb.addEventListener('click', () => connect('usb'));
  els.btnWelcomeUsb.addEventListener('click', () => connect('usb'));
  els.btnConnectMock.addEventListener('click', () => connect('mock'));
  els.btnWelcomeMock.addEventListener('click', () => connect('mock'));
  els.btnDisconnect.addEventListener('click', disconnect);

  els.btnSidebar.addEventListener('click', () => applySidebar(!state.sidebarOpen));
  els.btnViewList.addEventListener('click', () => applyView('list'));
  els.btnViewGrid.addEventListener('click', () => applyView('grid'));
  els.selectDensity.addEventListener('change', (e) => applyDensity(e.target.value));
  els.btnTheme.addEventListener('click', () => {
    const order = ['auto', 'light', 'dark'];
    const next = order[(order.indexOf(state.theme) + 1) % order.length];
    applyTheme(next);
  });

  els.btnCloseWebusbBanner.addEventListener('click', () => els.webusbBanner.classList.add('hidden'));
  els.btnCloseError.addEventListener('click', clearError);

  els.btnBack.addEventListener('click', goBack);
  els.btnUp.addEventListener('click', goUp);
  els.btnRefresh.addEventListener('click', refreshCurrentDir);
  els.btnNewFolder.addEventListener('click', createFolderPrompt);
  els.btnUpload.addEventListener('click', () => els.filePicker.click());
  els.filePicker.addEventListener('change', () => {
    uploadFiles(els.filePicker.files);
    els.filePicker.value = '';
  });

  els.btnCancelTransfer.addEventListener('click', () => {
    state.client?.cancel_active();
    els.transferStats.textContent = 'Cancelling…';
  });

  els.filterInput.addEventListener('input', (e) => {
    state.filter = e.target.value;
    renderEntries();
  });

  document.querySelectorAll('.col-header[data-sort]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const key = btn.getAttribute('data-sort');
      if (state.sortKey === key) {
        state.sortAsc = !state.sortAsc;
      } else {
        state.sortKey = key;
        state.sortAsc = true;
      }
      renderEntries();
    });
  });

  document.querySelectorAll('.place-btn').forEach((btn) => {
    btn.addEventListener('click', () => navigatePlace(btn.getAttribute('data-place') || ''));
  });

  els.paneContent.addEventListener('contextmenu', (ev) => {
    if (!state.connected) return;
    ev.preventDefault();
    showContextMenu(ev.clientX, ev.clientY, null);
  });

  document.addEventListener('click', hideContextMenu);

  // Drag & drop upload
  let dragDepth = 0;
  els.paneContent.addEventListener('dragenter', (ev) => {
    if (!state.connected) return;
    ev.preventDefault();
    dragDepth += 1;
    els.dropOverlay.classList.remove('hidden');
  });
  els.paneContent.addEventListener('dragover', (ev) => {
    if (!state.connected) return;
    ev.preventDefault();
  });
  els.paneContent.addEventListener('dragleave', () => {
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) els.dropOverlay.classList.add('hidden');
  });
  els.paneContent.addEventListener('drop', (ev) => {
    ev.preventDefault();
    dragDepth = 0;
    els.dropOverlay.classList.add('hidden');
    if (state.connected && ev.dataTransfer?.files?.length) {
      uploadFiles(ev.dataTransfer.files);
    }
  });

  els.promptForm.addEventListener('submit', (ev) => {
    ev.preventDefault();
    closePrompt(els.promptInput.value);
  });
  els.promptCancel.addEventListener('click', () => closePrompt(null));
  els.promptBackdrop.addEventListener('click', (ev) => {
    if (ev.target === els.promptBackdrop) closePrompt(null);
  });

  document.addEventListener('keydown', (ev) => {
    if (!els.promptBackdrop.classList.contains('hidden')) {
      if (ev.key === 'Escape') closePrompt(null);
      return;
    }
    if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === 'f') {
      ev.preventDefault();
      if (!els.filterInput.disabled) els.filterInput.focus();
      return;
    }
    const inInput = document.activeElement === els.filterInput;
    if (inInput) {
      if (ev.key === 'Escape') {
        els.filterInput.value = '';
        state.filter = '';
        els.filterInput.blur();
        renderEntries();
      }
      return;
    }
    if (!state.connected) return;
    if (ev.key === 'Backspace') {
      ev.preventDefault();
      goUp();
    } else if (ev.key === 'Enter') {
      const sel = selectedEntry();
      if (sel) openEntry(sel);
    } else if (ev.key === 'F2') {
      const sel = selectedEntry();
      if (sel) renameEntry(sel);
    } else if (ev.key === 'Escape') {
      hideContextMenu();
    }
  });
}

async function boot() {
  const params = new URLSearchParams(window.location.search);
  const queryTheme = params.get('theme');
  if (queryTheme === 'dark' || queryTheme === 'light' || queryTheme === 'auto') {
    applyTheme(queryTheme);
  } else {
    applyTheme(state.theme);
  }
  applyDensity(state.density);
  applySidebar(state.sidebarOpen);
  applyView(state.view);
  wireEvents();
  updateToolbarControls();

  try {
    await init();
    state.client = new WebMtpClient();
    const hasUsb = webusb_supported();
    const autoMock = params.get('mock') === '1' || params.get('mock') === 'true';
    els.webusbBanner.classList.toggle('hidden', hasUsb || autoMock);
    if (!hasUsb) {
      els.btnConnectUsb.title = 'WebUSB requires Chrome, Edge, Brave, or Opera over HTTPS';
    }
    setStatus('WASM module ready');
    if (autoMock) {
      await connect('mock');
    }
  } catch (err) {
    showError(`Failed to initialize WebAssembly module: ${err}`);
    setStatus('WASM load failed');
  }
}

boot();
