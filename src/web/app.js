'use strict';

(function () {
  var ACTIVE_PHASES = {
    checking: true,
    downloading: true,
    verifying: true,
    cleaning: true,
    url_downloading: true,
    uploading: true,
    restarting: true
  };

  // Label and tone of every task phase; the text lives in the catalogue.
  var PHASE_TONES = {
    idle: 'neutral',
    checking: 'busy',
    downloading: 'busy',
    verifying: 'busy',
    cleaning: 'busy',
    url_downloading: 'busy',
    uploading: 'busy',
    restarting: 'busy',
    up_to_date: 'ok',
    update_available: 'update',
    success: 'ok',
    error: 'error',
    disabled: 'disabled'
  };

  var KNOWN_STEP_STATUS = /^(pending|active|done|failed|skipped)$/;

  var HTML_ESCAPES = {
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;'
  };

  var ACTIVITY_PING_INTERVAL_MS = 10000;
  var ACTIVITY_EVENTS = ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart'];
  var FETCH_TIMEOUT_MS = 15000;
  var IDLE_WARNING_MS = 60000;
  var SNACKBAR_MS = 5600;

  // Translations of the dashboard, loaded from /locales/<lang>.json.
  var I18N = {
    lang: 'en',
    messages: {},
    numberFormat: null,
    relativeFormat: null,
    pluralRules: null
  };

  var store = {
    system: null,
    tasks: [],
    config: null,
    meta: null,
    session: null,
    lastActivityPing: 0,
    sessionEnded: false,
    statusTimer: null,
    filter: 'all',
    pending: new Map(),
    inFlight: new Set(),
    pendingCheckAll: false,
    checkAllSeenBusy: false,
    checkAllStarted: 0,
    pendingBatch: false,
    batchSeenActive: false,
    batchStarted: 0,
    processTaskId: null,
    restarts: [],
    statusLoading: false,
    statusErrorNotified: false,
    refreshTimer: null,
    snackQueue: [],
    snackShowing: false,
    snackTimer: null,
    snackAction: null,
    snackPaused: false,
    logCollapsed: false,
    seenLogSeq: new Set(),
    seenLogQueue: [],
    logCount: 0,
    logWasConnected: false,
    logRetries: 0,
    confirmResolver: null,
    // Difference between the server clock and this device's clock (ms).
    clockOffset: 0,
    idleDeadline: 0,
    idleWarningShown: false,
    source: null,
    dialogPointerDownOnBackdrop: false
  };

  var els = {};

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  async function init() {
    cacheElements();
    bindEvents();
    restoreLogState();
    I18N.lang = document.documentElement.getAttribute('data-mcsm-lang') || 'en';
    try {
      await loadCatalogue(I18N.lang, 0);
    } catch (error) {
      // Without the catalogue the page keeps its baked English text and
      // dynamic messages fall back to their keys; better than a blank page.
      I18N.messages = {};
    }
    document.documentElement.classList.remove('i18n-pending');
    applyTranslations(document);
    markCurrentLanguage();
    connectLogs();
    refreshStatus();
    loadConfig();
    loadSession();
    bindActivityTracking();
    // The periodic status poll keeps the live view going but must not count
    // as user activity, otherwise an idle timeout could never fire.
    store.statusTimer = window.setInterval(function () {
      refreshStatus({ background: true });
    }, 2500);
    window.setInterval(function () { tickClocks(); tickIdle(); }, 1000);
    window.setTimeout(function () {
      refreshStatus({ background: true });
    }, 600);
  }

  function cacheElements() {
    els.appShell = document.getElementById('appShell');
    els.userChip = document.getElementById('userChip');
    els.userAvatar = document.getElementById('userAvatar');
    els.userName = document.getElementById('userName');
    els.userRole = document.getElementById('userRole');
    els.logoutButton = document.getElementById('logoutButton');
    els.logoutForm = document.getElementById('logoutForm');
    els.logoutCsrf = document.getElementById('logoutCsrf');
    els.logoutReason = document.getElementById('logoutReason');
    els.systemChip = document.getElementById('systemChip');
    els.systemChipLabel = document.getElementById('systemChipLabel');
    els.checkAllButton = document.getElementById('checkAllButton');
    els.batchButton = document.getElementById('batchButton');
    els.settingsButton = document.getElementById('settingsButton');
    els.restartBadge = document.getElementById('restartBadge');
    els.restartBadgeText = document.getElementById('restartBadgeText');
    els.overviewSub = document.getElementById('overviewSub');
    els.metricUpdates = document.getElementById('metricUpdates');
    els.metricBusy = document.getElementById('metricBusy');
    els.metricQuota = document.getElementById('metricQuota');
    els.metricQuotaLabel = document.getElementById('metricQuotaLabel');
    els.metricNext = document.getElementById('metricNext');
    els.taskCountBadge = document.getElementById('taskCountBadge');
    els.taskGrid = document.getElementById('taskGrid');
    els.addTaskButton = document.getElementById('addTaskButton');
    els.langMenu = document.getElementById('langMenu');
    els.logDock = document.getElementById('logDock');
    els.logBody = document.getElementById('logBody');
    els.logLive = document.getElementById('logLive');
    els.logCount = document.getElementById('logCount');
    els.clearLogsButton = document.getElementById('clearLogsButton');
    els.toggleLogsButton = document.getElementById('toggleLogsButton');
    els.logToggleIcon = document.getElementById('logToggleIcon');
    els.snackbar = document.getElementById('snackbar');
    els.snackbarText = document.getElementById('snackbarText');
    els.snackbarAction = document.getElementById('snackbarAction');
    els.snackbarClose = document.getElementById('snackbarClose');
    els.processDialog = document.getElementById('processDialog');
    els.processSubtitle = document.getElementById('processSubtitle');
    els.processCurrentText = document.getElementById('processCurrentText');
    els.processRetryChip = document.getElementById('processRetryChip');
    els.processMeta = document.getElementById('processMeta');
    els.processTimeline = document.getElementById('processTimeline');
    els.taskDialog = document.getElementById('taskDialog');
    els.taskDialogTitle = document.getElementById('taskDialogTitle');
    els.taskForm = document.getElementById('taskForm');
    els.taskFormError = document.getElementById('taskFormError');
    els.taskFormErrorText = document.getElementById('taskFormErrorText');
    els.taskName = document.getElementById('taskName');
    els.taskSourceType = document.getElementById('taskSourceType');
    els.taskSourceLabel = document.getElementById('taskSourceLabel');
    els.taskSourceHint = document.getElementById('taskSourceHint');
    els.taskSourceError = document.getElementById('taskSourceError');
    els.taskRepo = document.getElementById('taskRepo');
    els.taskRegex = document.getElementById('taskRegex');
    els.taskRegexError = document.getElementById('taskRegexError');
    els.taskGameVersions = document.getElementById('taskGameVersions');
    els.taskLoaders = document.getElementById('taskLoaders');
    els.taskPlatformFilters = document.getElementById('field-task-platform-filters');
    els.taskCleanupOld = document.getElementById('taskCleanupOld');
    els.taskCleanupRegex = document.getElementById('taskCleanupRegex');
    els.taskDaemon = document.getElementById('taskDaemon');
    els.taskInstance = document.getElementById('taskInstance');
    els.taskTarget = document.getElementById('taskTarget');
    els.taskRestart = document.getElementById('taskRestart');
    els.taskPrerelease = document.getElementById('taskPrerelease');
    els.taskPrereleaseRow = document.getElementById('taskPrereleaseRow');
    els.taskEnabled = document.getElementById('taskEnabled');
    els.taskDeleteButton = document.getElementById('taskDeleteButton');
    els.taskSubmitButton = document.getElementById('taskSubmitButton');
    els.settingsDialog = document.getElementById('settingsDialog');
    els.settingsForm = document.getElementById('settingsForm');
    els.settingsFormError = document.getElementById('settingsFormError');
    els.settingsFormErrorText = document.getElementById('settingsFormErrorText');
    els.settingsInterval = document.getElementById('settingsInterval');
    els.settingsBaseUrl = document.getElementById('settingsBaseUrl');
    els.settingsApiKey = document.getElementById('settingsApiKey');
    els.apiKeyHint = document.getElementById('apiKeyHint');
    els.settingsDaemonScheme = document.getElementById('settingsDaemonScheme');
    els.settingsTimeout = document.getElementById('settingsTimeout');
    els.settingsApiInterval = document.getElementById('settingsApiInterval');
    els.settingsApiRetries = document.getElementById('settingsApiRetries');
    els.settingsUrlThreshold = document.getElementById('settingsUrlThreshold');
    els.settingsRestartMode = document.getElementById('settingsRestartMode');
    els.settingsInsecure = document.getElementById('settingsInsecure');
    els.settingsGithubToken = document.getElementById('settingsGithubToken');
    els.githubTokenHint = document.getElementById('githubTokenHint');
    els.settingsGithubApi = document.getElementById('settingsGithubApi');
    els.settingsCurseforgeKey = document.getElementById('settingsCurseforgeKey');
    els.curseforgeKeyHint = document.getElementById('curseforgeKeyHint');
    els.settingsPath = document.getElementById('settingsPath');
    els.settingsSubmitButton = document.getElementById('settingsSubmitButton');
    els.batchDialog = document.getElementById('batchDialog');
    els.batchForm = document.getElementById('batchForm');
    els.batchFormError = document.getElementById('batchFormError');
    els.batchFormErrorText = document.getElementById('batchFormErrorText');
    els.batchTaskList = document.getElementById('batchTaskList');
    els.batchSelectAll = document.getElementById('batchSelectAll');
    els.batchSelectedCount = document.getElementById('batchSelectedCount');
    els.batchRestartAt = document.getElementById('batchRestartAt');
    els.batchRestartMode = document.getElementById('batchRestartMode');
    els.batchSubmitButton = document.getElementById('batchSubmitButton');
    els.restartList = document.getElementById('restartList');
    els.confirmDialog = document.getElementById('confirmDialog');
    els.confirmTitle = document.getElementById('confirmTitle');
    els.confirmMessage = document.getElementById('confirmMessage');
    els.confirmAccept = document.getElementById('confirmAccept');
    els.confirmCancel = document.getElementById('confirmCancel');
    els.idleDialog = document.getElementById('idleDialog');
    els.idleMessage = document.getElementById('idleMessage');
    els.idleStayButton = document.getElementById('idleStayButton');
    els.filterButtons = Array.prototype.slice.call(document.querySelectorAll('.filter-chip'));
  }

  function bindEvents() {
    els.checkAllButton.addEventListener('click', triggerCheckAll);
    els.batchButton.addEventListener('click', openBatchDialog);
    els.restartBadge.addEventListener('click', openBatchDialog);
    els.settingsButton.addEventListener('click', openSettings);
    els.systemChip.addEventListener('click', openSettings);
    els.addTaskButton.addEventListener('click', function () { openTaskDialog(null); });
    els.taskSourceType.addEventListener('change', updateSourceUi);
    els.batchForm.addEventListener('submit', onBatchSubmit);
    els.batchSelectAll.addEventListener('change', toggleAllBatchTasks);
    els.batchTaskList.addEventListener('change', updateBatchSelection);
    els.restartList.addEventListener('click', onRestartListClick);
    els.idleStayButton.addEventListener('click', staySignedIn);

    els.filterButtons.forEach(function (button) {
      button.addEventListener('click', function () {
        store.filter = button.getAttribute('data-filter') || 'all';
        els.filterButtons.forEach(function (item) {
          item.setAttribute('aria-pressed', item === button ? 'true' : 'false');
        });
        renderTasks();
      });
    });

    els.taskGrid.addEventListener('click', onTaskGridClick);
    els.taskForm.addEventListener('submit', onTaskSubmit);
    els.settingsForm.addEventListener('submit', onSettingsSubmit);
    els.taskDeleteButton.addEventListener('click', onTaskDelete);

    Array.prototype.forEach.call(document.querySelectorAll('[data-close-dialog]'), function (button) {
      button.addEventListener('click', function () {
        var id = button.getAttribute('data-close-dialog');
        var dialog = document.getElementById(id);
        if (dialog) {
          dialog.close();
        }
      });
    });

    // Close a sheet only on a real click on the backdrop: a text selection
    // that starts inside the sheet and ends on the backdrop also fires a
    // click whose target is the dialog, and must not discard the form.
    Array.prototype.forEach.call(document.querySelectorAll('dialog.sheet'), function (dialog) {
      dialog.addEventListener('pointerdown', function (event) {
        store.dialogPointerDownOnBackdrop = event.target === dialog;
      });
      dialog.addEventListener('click', function (event) {
        if (event.target === dialog && store.dialogPointerDownOnBackdrop) {
          dialog.close();
        }
        store.dialogPointerDownOnBackdrop = false;
      });
    });

    els.clearLogsButton.addEventListener('click', clearLogs);
    els.toggleLogsButton.addEventListener('click', toggleLogs);
    els.snackbarClose.addEventListener('click', function () {
      hideSnackbar();
      nextSnackbar();
    });
    els.snackbarAction.addEventListener('click', function () {
      var action = store.snackAction;
      hideSnackbar();
      if (typeof action === 'function') {
        action();
      }
      nextSnackbar();
    });
    // Keep the message readable while it is hovered or focused.
    ['mouseenter', 'focusin'].forEach(function (name) {
      els.snackbar.addEventListener(name, function () { pauseSnackbar(true); });
    });
    ['mouseleave', 'focusout'].forEach(function (name) {
      els.snackbar.addEventListener(name, function () { pauseSnackbar(false); });
    });

    els.confirmAccept.addEventListener('click', function () { resolveConfirm(true); });
    els.confirmCancel.addEventListener('click', function () { resolveConfirm(false); });
    els.confirmDialog.addEventListener('close', function () {
      if (store.confirmResolver) {
        var resolver = store.confirmResolver;
        store.confirmResolver = null;
        resolver(false);
      }
    });

    els.logoutButton.addEventListener('click', function () { signOut(''); });

    document.addEventListener('click', function (event) {
      if (els.langMenu.open && !els.langMenu.contains(event.target)) {
        els.langMenu.open = false;
      }
    });
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape' && els.langMenu.open) {
        els.langMenu.open = false;
      }
    });

    window.addEventListener('resize', syncLogMetrics);
    window.addEventListener('online', function () { refreshStatus(); });
    els.logDock.addEventListener('transitionend', syncLogMetrics);
    document.addEventListener('visibilitychange', function () {
      if (!document.hidden) {
        refreshStatus();
      }
    });
  }

  // Translations -------------------------------------------------------------

  function interpolate(text, params) {
    if (!params) {
      return text;
    }
    Object.keys(params).forEach(function (name) {
      text = text.split('{' + name + '}').join(String(params[name]));
    });
    return text;
  }

  function t(key, params) {
    var text = I18N.messages[key];
    if (typeof text !== 'string') {
      // Fall back to the English form, then to the key itself so a gap is
      // visible rather than silently empty.
      text = key;
    }
    return interpolate(text, params);
  }

  /// Localised plural: `<key>.<form>` when the language has it, `<key>` otherwise.
  function tn(key, count, params) {
    var form = I18N.pluralRules ? I18N.pluralRules.select(count) : 'other';
    var text = I18N.messages[key + '.' + form];
    if (typeof text !== 'string') {
      text = I18N.messages[key];
    }
    if (typeof text !== 'string') {
      text = key;
    }
    return interpolate(text, Object.assign({}, params || {}, { n: formatNumber(count) }));
  }

  function formatNumber(value) {
    return I18N.numberFormat ? I18N.numberFormat.format(value) : String(value);
  }

  async function loadCatalogue(lang, attempt) {
    try {
      var response = await fetch('/locales/' + encodeURIComponent(lang) + '.json', { cache: 'no-cache' });
      if (!response.ok) {
        throw new Error('HTTP ' + response.status);
      }
      I18N.messages = await response.json();
    } catch (error) {
      if (attempt < 2) {
        await new Promise(function (resolve) { window.setTimeout(resolve, 400 * (attempt + 1)); });
        return loadCatalogue(lang, attempt + 1);
      }
      throw error;
    }
    I18N.lang = lang;
    try {
      I18N.numberFormat = new Intl.NumberFormat(lang);
      I18N.relativeFormat = new Intl.RelativeTimeFormat(lang, { numeric: 'auto' });
      I18N.pluralRules = new Intl.PluralRules(lang);
    } catch (error) {
      I18N.numberFormat = null;
      I18N.relativeFormat = null;
      I18N.pluralRules = null;
    }
  }

  /// Fills every element marked with `data-i18n` (text) or
  /// `data-i18n-title` / `-aria-label` / `-placeholder` (attributes).
  function applyTranslations(root) {
    Array.prototype.forEach.call(root.querySelectorAll('[data-i18n]'), function (element) {
      element.textContent = t(element.getAttribute('data-i18n'));
    });
    Array.prototype.forEach.call(root.querySelectorAll('[data-i18n-title]'), function (element) {
      element.title = t(element.getAttribute('data-i18n-title'));
    });
    Array.prototype.forEach.call(root.querySelectorAll('[data-i18n-aria-label]'), function (element) {
      element.setAttribute('aria-label', t(element.getAttribute('data-i18n-aria-label')));
    });
    Array.prototype.forEach.call(root.querySelectorAll('[data-i18n-placeholder]'), function (element) {
      element.placeholder = t(element.getAttribute('data-i18n-placeholder'));
    });
  }

  function markCurrentLanguage() {
    Array.prototype.forEach.call(els.langMenu.querySelectorAll('a[hreflang]'), function (link) {
      link.setAttribute('aria-current', link.getAttribute('hreflang') === I18N.lang ? 'true' : 'false');
    });
  }

  function phaseText(phase) {
    var text = I18N.messages['tasks.phase.' + phase];
    return typeof text === 'string' ? text : phase;
  }

  // Signed-in user and session lifecycle -------------------------------------

  async function loadSession() {
    try {
      var data = await api('/api/session');
      store.session = data;
      renderSession();
    } catch (error) {
      // The status poll retries while the session is unknown and reports
      // connection problems.
    }
  }

  function renderSession() {
    var session = store.session;
    if (!session) {
      return;
    }
    var name = String(session.display_name || session.subject || '').trim();
    els.userName.textContent = name || t('nav.signedIn');
    // codePointAt keeps a leading emoji or other astral character intact.
    els.userAvatar.textContent = name ? String.fromCodePoint(name.codePointAt(0) || 63) : '?';
    els.userRole.textContent = session.role_label || t('role.' + (session.role || 'viewer'));
    els.userChip.title = name && session.subject && name !== session.subject
      ? name + ' · ' + session.subject
      : (name || t('nav.account.title'));
    if (typeof session.idle_expires_at === 'number') {
      store.idleDeadline = session.idle_expires_at;
    } else {
      store.idleDeadline = 0;
    }
    applyRoleVisibility();
    renderTasks();
  }

  function canWrite() {
    return Boolean(store.session && store.session.can_write);
  }

  function canConfigure() {
    return Boolean(store.session && store.session.can_configure);
  }

  /// Controls the current role may not use are hidden rather than disabled,
  /// so nobody is offered a button that can only fail.
  function applyRoleVisibility() {
    Array.prototype.forEach.call(document.querySelectorAll('[data-requires]'), function (element) {
      var requirement = element.getAttribute('data-requires');
      element.hidden = requirement === 'write' ? !canWrite() : !canConfigure();
    });
  }

  function bindActivityTracking() {
    ACTIVITY_EVENTS.forEach(function (name) {
      window.addEventListener(name, noteActivity, { passive: true });
    });
  }

  // Real interaction is reported to the server (throttled) so the idle
  // timeout tracks the user rather than the automatic polling.
  function noteActivity() {
    if (store.sessionEnded || document.hidden || !store.session) {
      return;
    }
    var now = Date.now();
    if (now - store.lastActivityPing < ACTIVITY_PING_INTERVAL_MS) {
      return;
    }
    store.lastActivityPing = now;
    pingSession();
  }

  async function pingSession() {
    try {
      store.session = await api('/api/session', { method: 'POST' });
      renderSession();
      if (store.idleDeadline) {
        window.setTimeout(tickIdle, 0);
      }
    } catch (error) {
      // Transient failures are surfaced by the status poll.
    }
  }

  /// Warns shortly before the idle timeout ends; the server stays the only
  /// authority on when a session actually expires.
  function tickIdle() {
    if (!store.idleDeadline || store.sessionEnded || els.idleDialog.open) {
      return;
    }
    var remaining = store.idleDeadline - serverNow();
    if (remaining <= 0) {
      return;
    }
    if (remaining <= IDLE_WARNING_MS) {
      els.idleMessage.textContent = t('idle.message', { seconds: Math.max(1, Math.ceil(remaining / 1000)) });
      els.idleDialog.showModal();
    }
  }

  async function staySignedIn() {
    store.lastActivityPing = 0;
    if (els.idleDialog.open) {
      els.idleDialog.close();
    }
    await pingSession();
  }

  function endSession(code) {
    if (store.sessionEnded) {
      return;
    }
    stopDashboard();
    if (code === 'session_idle') {
      // The server decides whether the CasDoor session ends as well.
      signOut('idle');
    } else {
      window.location.replace('/');
    }
  }

  function signOut(reason) {
    // Stop polling first: an in-flight poll would otherwise see the session
    // disappear mid-navigation and redirect elsewhere.
    stopDashboard();
    els.logoutReason.value = reason || '';
    els.logoutCsrf.value = cookieValue('mcsm_csrf');
    els.logoutForm.submit();
  }

  function stopDashboard() {
    if (store.sessionEnded) {
      return;
    }
    store.sessionEnded = true;
    window.clearTimeout(store.refreshTimer);
    window.clearInterval(store.statusTimer);
    if (store.source) {
      store.source.close();
      store.source = null;
    }
  }

  function esc(value) {
    return String(value === undefined || value === null ? '' : value).replace(/[&<>"']/g, function (character) {
      return HTML_ESCAPES[character];
    });
  }

  function icon(name, extraClass) {
    return '<svg class="icon ' + (extraClass || '') + '" aria-hidden="true"><use href="#i-' + name + '"></use></svg>';
  }

  /// Server time on this device's clock; the two often differ by minutes.
  function serverNow() {
    return Date.now() + store.clockOffset;
  }

  async function api(path, options) {
    var opts = options || {};
    var controller = new AbortController();
    var timer = window.setTimeout(function () { controller.abort(); }, FETCH_TIMEOUT_MS);
    var headers = Object.assign({ 'Accept': 'application/json' }, opts.headers || {});
    var csrf = cookieValue('mcsm_csrf');
    if (csrf) {
      headers['X-CSRF-Token'] = csrf;
    }
    if (opts.background) {
      headers['X-MCSM-Background'] = '1';
    }
    if (opts.body) {
      headers['Content-Type'] = 'application/json';
    }
    var response;
    try {
      response = await fetch(path, Object.assign({}, opts, { headers: headers, signal: controller.signal }));
    } catch (error) {
      window.clearTimeout(timer);
      var failure = new Error(controller.signal.aborted ? t('api.timeout') : t('api.network'));
      failure.code = controller.signal.aborted ? 'timeout' : 'network';
      throw failure;
    }
    window.clearTimeout(timer);
    var text = await response.text();
    var data = null;
    if (text) {
      try {
        data = JSON.parse(text);
      } catch (error) {
        data = { error: text.slice(0, 300) };
      }
    }
    if (response.status === 401 && data && (data.code === 'session_idle' || data.code === 'sso_required')) {
      endSession(data.code);
      // The page is navigating away; leave the caller pending instead of
      // surfacing an error for a request whose result no longer matters.
      return new Promise(function () {});
    }
    if (!response.ok) {
      var failure = new Error(data && data.error ? data.error : t('api.requestFailed', { status: response.status }));
      failure.status = response.status;
      failure.code = data && data.code ? data.code : null;
      throw failure;
    }
    return data;
  }

  function cookieValue(name) {
    var prefix = name + '=';
    var parts = String(document.cookie || '').split(';');
    for (var index = 0; index < parts.length; index += 1) {
      var part = parts[index].trim();
      if (part.indexOf(prefix) === 0) {
        return decodeURIComponent(part.slice(prefix.length));
      }
    }
    return '';
  }

  function scheduleRefresh(delay) {
    window.clearTimeout(store.refreshTimer);
    store.refreshTimer = window.setTimeout(function () {
      refreshStatus();
    }, delay);
  }

  async function refreshStatus(options) {
    if (store.statusLoading || store.sessionEnded) {
      return;
    }
    store.statusLoading = true;
    try {
      var data = await api('/api/status', { background: Boolean(options && options.background) });
      if (!store.session) {
        // The session request at start-up may have failed; retry here so
        // activity is reported and the role is known.
        await loadSession();
      }
      if (data.system && typeof data.system.now === 'number') {
        store.clockOffset = data.system.now - Date.now();
      }
      store.system = data.system;
      store.tasks = data.tasks || [];
      store.restarts = data.scheduled_restarts || [];
      store.statusErrorNotified = false;
      reconcilePending();
      renderSystem();
      renderTasks();
      if (els.processDialog.open) {
        renderProcessDialog();
      }
      renderRestartBadge();
      if (els.batchDialog.open) {
        renderRestartList();
      }
      updateTopButton();
      updateBatchButton();
      tickIdle();
      if (store.pending.size > 0 || store.pendingCheckAll || store.pendingBatch) {
        scheduleRefresh(1200);
      }
    } catch (error) {
      handleStatusError(error);
    } finally {
      store.statusLoading = false;
    }
  }

  function handleStatusError(error) {
    if (error && error.code === 'sso_not_configured') {
      // The server refuses everything until single sign-on is set up; no
      // amount of retrying helps, so stop polling and say so.
      stopDashboard();
      renderFatalError(t('overview.ssoPending'), '', false);
      return;
    }
    if (!store.system) {
      renderFatalError(t('overview.backendDown'), error.message, true);
    }
    els.systemChip.classList.remove('is-busy');
    els.systemChip.classList.add('is-warning');
    els.systemChipLabel.textContent = t('overview.chip.disconnected');
    els.systemChip.title = t('overview.apiUnreachable', { error: error.message });
    els.overviewSub.textContent = t('overview.apiUnreachable', { error: error.message });
    if (!store.statusErrorNotified) {
      store.statusErrorNotified = true;
      showSnackbar(t('overview.statusFailed', { error: error.message }), t('overview.retryConnection'), function () { refreshStatus(); });
    }
  }

  function reconcilePending() {
    if (!store.system) {
      return;
    }
    store.pending.forEach(function (pending, id) {
      var task = findTask(id);
      if (!task) {
        store.pending.delete(id);
        return;
      }
      if (ACTIVE_PHASES[task.phase]) {
        pending.seenBusy = true;
        return;
      }
      var elapsed = serverNow() - pending.started;
      if (pending.seenBusy || elapsed > 1500) {
        store.pending.delete(id);
        if (task.phase === 'error') {
          showSnackbar(t('tasks.snackbar.failed', { name: task.name, error: task.last_error || t('common.unknownError') }), t('common.viewLogs'), openLogs);
        } else {
          showSnackbar(t('tasks.snackbar.phase', { name: task.name, phase: phaseLabel(task) }), t('common.viewLogs'), openLogs);
        }
      }
    });

    if (store.pendingCheckAll) {
      if (store.system.checking_all) {
        store.checkAllSeenBusy = true;
      } else if (store.checkAllSeenBusy || serverNow() - store.checkAllStarted > 1500) {
        store.pendingCheckAll = false;
        store.checkAllSeenBusy = false;
        showSnackbar(tn('tasks.snackbar.checkAllDone', store.system.update_count || 0), t('common.viewLogs'), openLogs);
      }
    }

    if (store.pendingBatch) {
      if (store.system.batch_active) {
        store.batchSeenActive = true;
      } else if (store.batchSeenActive || serverNow() - store.batchStarted > 2000) {
        store.pendingBatch = false;
        store.batchSeenActive = false;
        showSnackbar(t('batch.snackbar.finished'), t('batch.snackbar.openPlan'), openBatchDialog);
      }
    }
  }

  function renderSystem() {
    var system = store.system;
    if (!system) {
      return;
    }
    var quota = null;
    store.tasks.forEach(function (task) {
      if (typeof task.rate_limit_remaining === 'number') {
        if (quota === null || task.rate_limit_remaining < quota) {
          quota = task.rate_limit_remaining;
        }
      }
    });

    if (system.batch_active) {
      setSystemChip('is-busy', 'overview.chip.batch');
    } else if (system.checking_all) {
      setSystemChip('is-busy', 'overview.chip.checking');
    } else if (!system.mcsm_configured) {
      setSystemChip('is-warning', 'overview.chip.mcsm');
    } else {
      setSystemChip('', 'overview.chip.running');
    }
    if (canConfigure()) {
      els.systemChip.title = t('nav.system.title');
    } else {
      els.systemChip.title = t('nav.system.title');
    }

    els.metricUpdates.textContent = formatNumber(system.update_count || 0) + ' / ' + formatNumber(system.enabled_count || 0);
    els.metricBusy.textContent = formatNumber(system.busy_count || 0);
    els.metricQuota.textContent = quota === null ? '—' : formatNumber(quota);
    els.metricQuotaLabel.textContent = system.github_authenticated ? t('overview.metric.quotaToken') : t('overview.metric.quota');

    var bits = [];
    bits.push(tn('overview.summary.enabled', system.enabled_count || 0));
    bits.push(system.mcsm_configured ? t('overview.summary.mcsmReady') : t('overview.summary.mcsmPending'));
    bits.push(t('overview.summary.uptime', { uptime: formatUptime(system.uptime_secs) }));
    if (system.last_check_at) {
      bits.push(t('overview.summary.lastCheck', { time: formatRelative(system.last_check_at) }));
    }
    if (system.scheduled_restart_count) {
      bits.push(tn('overview.summary.restarts', system.scheduled_restart_count));
    }
    els.overviewSub.textContent = bits.join(' · ');
    els.taskCountBadge.textContent = formatNumber((store.tasks || []).length);
    var dense = (store.tasks || []).length > 3;
    if (els.appShell.classList.contains('is-dense') !== dense) {
      els.appShell.classList.toggle('is-dense', dense);
      syncLogMetrics();
    }
    tickClocks();
  }

  function setSystemChip(tone, key) {
    els.systemChip.classList.remove('is-warning', 'is-busy');
    if (tone) {
      els.systemChip.classList.add(tone);
    }
    els.systemChipLabel.textContent = t(key);
    els.systemChip.setAttribute('aria-label', t(key));
    els.systemChip.title = canConfigure() ? t(key) + ' · ' + t('nav.system.title') : t(key);
  }

  function tickClocks() {
    if (!store.system) {
      return;
    }
    if (store.system.checking_all) {
      els.metricNext.textContent = t('overview.checking');
      return;
    }
    var next = store.system.next_check_at;
    if (!next) {
      els.metricNext.textContent = t('overview.waiting');
      return;
    }
    var remaining = Math.max(0, Math.ceil((next - serverNow()) / 1000));
    els.metricNext.textContent = formatCountdown(remaining);
  }

  function renderTasks() {
    var tasks = filterTasks();
    var signature = [store.filter, JSON.stringify(store.tasks), Array.from(store.pending.keys()).join(','), Array.from(store.inFlight).join(','), canWrite() ? 'w' : '', canConfigure() ? 'c' : ''].join('|');
    if (els.taskGrid.getAttribute('data-signature') === signature) {
      return;
    }
    // Keep keyboard focus on the same control when the grid is re-rendered.
    var active = document.activeElement;
    var focusSelector = '';
    if (active && els.taskGrid.contains(active) && active.hasAttribute('data-action')) {
      focusSelector = '[data-action="' + active.getAttribute('data-action') + '"]' + (active.hasAttribute('data-id') ? '[data-id="' + active.getAttribute('data-id') + '"]' : '');
    }
    els.taskGrid.setAttribute('data-signature', signature);
    els.taskGrid.setAttribute('aria-busy', 'false');

    var banner = '';
    if (store.tasks.length && !canWrite()) {
      banner = '<div class="empty-state is-banner" style="grid-column:1/-1;padding:18px 20px">'
        + '<h3 class="empty-title" style="font-size:16px">' + esc(t('tasks.readonly.title')) + '</h3>'
        + '<p class="empty-copy" style="margin:0">' + esc(t('tasks.readonly.copy')) + '</p>'
        + '</div>';
    }
    if (!store.tasks.length) {
      els.taskGrid.innerHTML = emptyStateHtml('empty', t('tasks.empty.title'), t('tasks.empty.copy'), canConfigure() ? t('tasks.empty.action') : '', canConfigure() ? 'add' : '');
      return;
    }
    if (!tasks.length) {
      els.taskGrid.innerHTML = emptyStateHtml('filter', t('tasks.filterEmpty.title'), t('tasks.filterEmpty.copy'), t('tasks.filterEmpty.action'), 'reset-filter');
      return;
    }
    els.taskGrid.innerHTML = banner + tasks.map(function (task) {
      return taskCardHtml(task);
    }).join('');
    if (focusSelector) {
      var restored = els.taskGrid.querySelector(focusSelector);
      if (restored && !restored.disabled) {
        restored.focus({ preventScroll: true });
      }
    }
  }

  function filterTasks() {
    return store.tasks.filter(function (task) {
      if (store.filter === 'updates') {
        // Same population as the "channels with updates" metric.
        return Boolean(task.update_available) && task.enabled !== false;
      }
      if (store.filter === 'busy') {
        return isTaskBusy(task);
      }
      if (store.filter === 'error') {
        return task.phase === 'error';
      }
      return true;
    });
  }

  function taskCardHtml(task) {
    var category = ['core', 'plugin', 'mod', 'other'].indexOf(task.category) >= 0 ? task.category : 'other';
    var busy = isTaskBusy(task);
    var phase = PHASE_TONES[task.phase] ? task.phase : 'idle';
    var meta = statusMeta(task, busy);
    var iconName = category === 'core' ? 'server' : (category === 'plugin' ? 'plug' : (category === 'mod' ? 'layers' : 'box'));
    var currentVersion = task.current_version ? esc(task.current_version) : esc(t('tasks.notDeployed'));
    var latestVersion = task.latest_version ? esc(task.latest_version) : '—';
    var currentIsEmpty = !task.current_version;
    var latestIsEmpty = !task.latest_version;
    var assetName = task.latest_asset ? esc(task.latest_asset) : esc(t('tasks.waitingFirstCheck'));
    var footnote = task.current_version && task.last_updated_at
      ? t('tasks.deployedAt', { time: formatRelative(task.last_updated_at) })
      : (task.last_checked_at ? t('tasks.checkedAt', { time: formatRelative(task.last_checked_at) }) : t('tasks.neverChecked'));
    if (task.restart_deferred && phase === 'success') {
      footnote = t('tasks.restartDeferredPrefix', { text: footnote });
    }
    var provider = task.source_type || 'github';
    var providerLabel = platformLabel(provider);
    var sourceValue = String(task.source || '');
    var sourceHref = providerSourceUrl(provider, sourceValue);
    var sourceIconName = provider === 'github' ? 'github' : (provider === 'spigot' ? 'plug' : 'package');
    var actionDisabled = busy || !task.enabled ? ' disabled' : '';
    var actionTitle = !task.enabled ? ' title="' + esc(t('tasks.channelDisabled')) + '"' : '';
    var progress = progressHtml(task);
    var error = '';
    if (phase === 'error' && task.last_error) {
      error = '<div class="card-error" title="' + esc(task.last_error) + '">' + icon('alert') + '<span>' + esc(task.last_error) + '</span></div>';
    } else if (task.last_error) {
      // A deployment that succeeded with a warning (e.g. clean-up failed).
      error = '<div class="card-error is-warning" title="' + esc(task.last_error) + '">' + icon('alert') + '<span>' + esc(task.last_error) + '</span></div>';
    }
    var spinner = busy ? '<span class="spinner spinner-sm"></span>' : icon('download', 'icon-sm');
    var statusDot = ACTIVE_PHASES[phase] || busy
      ? '<span class="spinner spinner-xs"></span>'
      : '<span class="status-dot" aria-hidden="true"></span>';
    var actions = '<button type="button" class="icon-btn" data-action="process" data-id="' + esc(task.id) + '" title="' + esc(t('tasks.viewProcess')) + '" aria-label="' + esc(t('tasks.viewProcess')) + '">' + icon('activity', 'icon-sm') + '</button>';
    if (canWrite()) {
      actions += '<button type="button" class="icon-btn" data-action="check" data-id="' + esc(task.id) + '" title="' + esc(t('tasks.checkNow')) + '" aria-label="' + esc(t('tasks.checkNow')) + '"' + actionDisabled + actionTitle + '>' + icon('refresh', 'icon-sm') + '</button>'
        + '<button type="button" class="btn btn-primary" data-action="update" data-id="' + esc(task.id) + '"' + actionDisabled + actionTitle + '>' + spinner + '<span>' + esc(busy && !ACTIVE_PHASES[phase] ? t('tasks.status.working') : t('tasks.updateNow')) + '</span></button>';
    }
    if (canConfigure()) {
      actions += '<button type="button" class="btn btn-ghost" data-action="edit" data-id="' + esc(task.id) + '">' + esc(t('common.edit')) + '</button>';
    }

    return '<article class="task-card" data-id="' + esc(task.id) + '" data-phase="' + esc(phase) + '" data-disabled="' + (task.enabled ? 'false' : 'true') + '">'
      + '<div class="task-top">'
      +   '<div class="type-emblem type-' + category + '" aria-hidden="true">' + icon(iconName) + '</div>'
      +   '<div class="task-title-block">'
      +     '<div class="task-title-row"><h3 class="task-name" title="' + esc(task.name) + '">' + esc(task.name) + '</h3></div>'
      +     '<div class="task-sub-row">'
      +       '<a class="repo-link" href="' + esc(sourceHref) + '" target="_blank" rel="noopener noreferrer" title="' + esc(t('tasks.openSource', { provider: providerLabel })) + '">'
      +       icon(sourceIconName, 'icon-sm') + '<span class="truncate">' + esc(sourceValue) + '</span>' + icon('external', 'icon-sm') + '</a>'
      +       '<span class="type-chip">' + esc(t('tasks.category.' + category)) + '</span>'
      +       '<span class="type-chip">' + esc(providerLabel) + '</span></div>'
      +   '</div>'
      +   '<span class="status-chip tone-' + esc(meta.tone) + '">' + statusDot + '<span>' + esc(meta.label) + '</span></span>'
      + '</div>'
      + '<div class="task-meta">'
      +   '<span title="' + esc(t('tasks.instanceUuid')) + '">' + icon('server', 'icon-sm') + '<span class="truncate">' + esc(shortId(task.mcsm_instance_uuid)) + '</span></span>'
      +   '<span title="' + esc(task.mcsm_target_path) + '">' + icon('folder', 'icon-sm') + '<span class="truncate">' + esc(task.mcsm_target_path) + '</span></span>'
      + '</div>'
      + '<div class="version-panel">'
      +   '<div class="version-cell"><span class="version-label">' + esc(t('tasks.currentVersion')) + '</span><span class="version-value ' + (currentIsEmpty ? 'is-empty' : '') + '" title="' + currentVersion + '">' + currentVersion + '</span></div>'
      +   '<div class="version-arrow" aria-hidden="true">' + icon('arrow-right', 'icon-sm') + '</div>'
      +   '<div class="version-cell"><span class="version-label">' + esc(t('tasks.latestVersion')) + '</span><span class="version-value ' + (latestIsEmpty ? 'is-empty' : 'is-latest') + '" title="' + latestVersion + '">' + latestVersion + '</span></div>'
      + '</div>'
      + pipelineHtml(task)
      + '<div class="asset-row" title="' + esc(task.latest_asset || '') + '">' + icon(busy ? 'activity' : 'package', 'icon-sm') + '<code>' + assetName + '</code></div>'
      + progress
      + error
      + '<div class="card-footer">'
      +   '<span class="card-footnote">' + esc(task.enabled ? footnote : t('tasks.channelDisabled')) + '</span>'
      +   '<div class="card-actions">' + actions + '</div>'
      + '</div>'
      + '</article>';
  }

  function pipelineHtml(task) {
    var labels = task.restart
      ? [t('tasks.pipeline.check'), t('tasks.pipeline.download'), t('tasks.pipeline.upload'), t('tasks.pipeline.restart')]
      : [t('tasks.pipeline.check'), t('tasks.pipeline.download'), t('tasks.pipeline.upload'), t('tasks.pipeline.done')];
    var progress = pipelineProgress(task);
    var html = '<div class="pipeline" aria-label="' + esc(t('tasks.pipeline.aria')) + '">';
    for (var index = 0; index < labels.length; index += 1) {
      var classes = 'pipeline-step';
      if (index < progress.done) {
        classes += ' is-done';
      }
      if (index === progress.active) {
        classes += ' is-active';
      }
      html += '<div class="' + classes + '"><span class="step-dot" aria-hidden="true"></span><span class="step-label">' + esc(labels[index]) + '</span></div>';
    }
    return html + '</div>';
  }

  function pipelineProgress(task) {
    var phase = task.phase || 'idle';
    if (phase === 'checking') {
      return { done: 0, active: 0 };
    }
    if (phase === 'downloading' || phase === 'verifying') {
      return { done: 1, active: 1 };
    }
    if (phase === 'cleaning' || phase === 'url_downloading' || phase === 'uploading') {
      return { done: 2, active: 2 };
    }
    if (phase === 'restarting') {
      return { done: 3, active: 3 };
    }
    if (phase === 'success') {
      return { done: 4, active: -1 };
    }
    if (phase === 'up_to_date' || phase === 'update_available') {
      return { done: 1, active: -1 };
    }
    return { done: 0, active: -1 };
  }

  function percentText(value) {
    var percent = Math.max(0, Math.min(100, Number(value) || 0));
    return Math.round(percent) + '%';
  }

  function progressHtml(task) {
    var phase = task.phase;
    var progress = task.progress;
    var bar = function (value, indeterminate) {
      var percent = Math.max(0, Math.min(100, Number(value) || 0));
      return '<div class="linear-progress' + (indeterminate ? ' is-indeterminate' : '') + '"><span style="width:' + percent + '%"></span></div>';
    };
    if (phase === 'cleaning') {
      return '<div class="card-progress"><div class="progress-meta"><span>' + esc(t('tasks.progress.cleaning')) + '</span><span>' + esc(t('tasks.progress.cleaningShort')) + '</span></div><div class="linear-progress is-indeterminate"><span></span></div></div>';
    }
    if (phase === 'downloading' || phase === 'url_downloading') {
      var percent = progress && typeof progress.percent === 'number' ? progress.percent : 0;
      var total = progress && progress.total ? formatBytes(progress.total) : t('tasks.progress.unknownSize');
      var downloaded = progress ? formatBytes(progress.downloaded) : '0 B';
      var indeterminate = !progress || !progress.total;
      var label = phase === 'downloading'
        ? t('tasks.progress.downloading', { downloaded: downloaded, total: total })
        : t('tasks.progress.urlDownloading', { downloaded: downloaded, total: total });
      return '<div class="card-progress">'
        + '<div class="progress-meta"><span>' + esc(label) + '</span><span>' + esc(indeterminate ? t('tasks.progress.inProgress') : percentText(percent)) + '</span></div>'
        + bar(percent, indeterminate)
        + '</div>';
    }
    if (phase === 'uploading') {
      return '<div class="card-progress"><div class="progress-meta"><span>' + esc(t('tasks.progress.uploading')) + '</span><span>' + esc(t('tasks.phase.uploading')) + '</span></div><div class="linear-progress is-indeterminate"><span></span></div></div>';
    }
    if (phase === 'restarting') {
      return '<div class="card-progress"><div class="progress-meta"><span>' + esc(t('tasks.progress.uploaded')) + '</span><span>' + esc(t('tasks.phase.restarting')) + '</span></div><div class="linear-progress is-indeterminate"><span></span></div></div>';
    }
    if (phase === 'verifying') {
      return '<div class="card-progress"><div class="progress-meta"><span>' + esc(t('tasks.progress.verifying')) + '</span><span>' + esc(t('tasks.phase.verifying')) + '</span></div><div class="linear-progress is-indeterminate"><span></span></div></div>';
    }
    return '';
  }

  function statusMeta(task, busy) {
    if (!task.enabled) {
      return { label: t('tasks.phase.disabled'), tone: 'disabled' };
    }
    if (task.restart_deferred && task.phase === 'success') {
      return { label: t('tasks.status.restartPending'), tone: 'update' };
    }
    if (busy && task.retry_count > 0) {
      return { label: t('tasks.status.retrying'), tone: 'update' };
    }
    if (busy && !ACTIVE_PHASES[task.phase]) {
      return { label: t('tasks.status.working'), tone: 'busy' };
    }
    return { label: phaseText(task.phase || 'idle'), tone: PHASE_TONES[task.phase] || 'neutral' };
  }

  function phaseLabel(task) {
    if (task.phase === 'error') {
      return t('tasks.phaseLabel.error');
    }
    if (task.phase === 'success') {
      return t('tasks.phaseLabel.success');
    }
    if (task.phase === 'up_to_date') {
      return t('tasks.phaseLabel.up_to_date');
    }
    if (task.phase === 'update_available') {
      return t('tasks.phaseLabel.update_available');
    }
    return PHASE_TONES[task.phase] ? phaseText(task.phase) : t('tasks.phaseLabel.done');
  }

  function isTaskBusy(task) {
    return Boolean(ACTIVE_PHASES[task.phase]) || store.pending.has(task.id) || store.inFlight.has(task.id);
  }

  function findTask(id) {
    for (var index = 0; index < store.tasks.length; index += 1) {
      if (store.tasks[index].id === id) {
        return store.tasks[index];
      }
    }
    return null;
  }

  function emptyStateHtml(kind, title, copy, actionLabel, action) {
    var iconName = kind === 'filter' ? 'package' : 'rocket';
    var button = action && actionLabel
      ? '<button type="button" class="btn btn-secondary" data-action="' + esc(action) + '">' + (action === 'add' ? icon('plus', 'icon-sm') : '') + esc(actionLabel) + '</button>'
      : '';
    return '<div class="empty-state">'
      + '<div class="empty-icon" aria-hidden="true">' + icon(iconName) + '</div>'
      + '<h3 class="empty-title">' + esc(title) + '</h3>'
      + '<p class="empty-copy">' + esc(copy) + '</p>'
      + button
      + '</div>';
  }

  function renderFatalError(title, message, retry) {
    els.taskGrid.setAttribute('data-signature', '');
    els.taskGrid.setAttribute('aria-busy', 'false');
    els.taskGrid.innerHTML = '<div class="empty-state">'
      + '<div class="empty-icon is-error">' + icon('alert') + '</div>'
      + '<h3 class="empty-title">' + esc(title) + '</h3>'
      + (message ? '<p class="empty-copy">' + esc(message) + '</p>' : '')
      + (retry ? '<button type="button" class="btn btn-secondary" data-action="retry">' + esc(t('overview.retryConnection')) + '</button>' : '')
      + '</div>';
  }

  function onTaskGridClick(event) {
    var trigger = event.target.closest('[data-action]');
    if (!trigger) {
      return;
    }
    var action = trigger.getAttribute('data-action');
    var id = trigger.getAttribute('data-id');
    if (action === 'add') {
      openTaskDialog(null);
      return;
    }
    if (action === 'reset-filter') {
      store.filter = 'all';
      els.filterButtons.forEach(function (button) {
        button.setAttribute('aria-pressed', button.getAttribute('data-filter') === 'all' ? 'true' : 'false');
      });
      renderTasks();
      return;
    }
    if (action === 'retry') {
      refreshStatus();
      return;
    }
    if (action === 'edit') {
      openTaskDialog(id);
      return;
    }
    if (action === 'process') {
      openProcessDialog(id);
      return;
    }
    if (action === 'check' || action === 'update') {
      triggerTask(id, action);
    }
  }

  function openProcessDialog(id) {
    var task = findTask(id);
    if (!task) {
      return;
    }
    store.processTaskId = id;
    renderProcessDialog();
    if (!els.processDialog.open) {
      els.processDialog.showModal();
    }
  }

  function renderProcessDialog() {
    var task = findTask(store.processTaskId);
    if (!task) {
      return;
    }
    els.processSubtitle.textContent = task.name + ' · ' + (task.mcsm_target_path || t('process.noTarget'));
    els.processCurrentText.textContent = task.current_detail
      || (task.last_error ? t('process.lastError', { error: task.last_error }) : t('process.waiting'));
    var retries = Number(task.retry_count) || 0;
    if (retries > 0) {
      els.processRetryChip.style.display = '';
      els.processRetryChip.textContent = tn('process.retries', retries);
    } else {
      els.processRetryChip.style.display = 'none';
    }

    var meta = [];
    meta.push('<span>' + esc(t('process.meta.phase', { phase: statusMeta(task, isTaskBusy(task)).label })) + '</span>');
    if (task.current_version || task.latest_version) {
      meta.push('<span>' + esc(t('process.meta.version', { current: task.current_version || t('tasks.notDeployed'), latest: task.latest_version || '—' })) + '</span>');
    }
    if (task.last_updated_at) {
      meta.push('<span>' + esc(t('process.meta.lastDeploy', { time: formatRelative(task.last_updated_at) })) + '</span>');
    }
    if (task.restart_deferred) {
      meta.push('<span>' + esc(t('process.meta.restartQueued')) + '</span>');
    }
    els.processMeta.innerHTML = meta.join('');

    var steps = task.steps || [];
    if (!steps.length) {
      els.processTimeline.innerHTML = '<li class="process-empty">' + esc(t('process.empty')) + '</li>';
      return;
    }
    var html = '';
    for (var index = 0; index < steps.length; index += 1) {
      var step = steps[index];
      var status = KNOWN_STEP_STATUS.test(step.status || '') ? step.status : 'pending';
      var marker;
      if (status === 'active') {
        marker = '<span class="spinner spinner-sm"></span>';
      } else {
        var markerIcon = status === 'done' ? 'check' : (status === 'failed' ? 'alert' : (status === 'skipped' ? 'info' : 'clock'));
        marker = icon(markerIcon, 'icon-sm');
      }
      var started = step.started_at ? formatTime(step.started_at) : '';
      var finished = step.finished_at ? formatTime(step.finished_at) : '';
      var metaLine = '';
      if (started) {
        metaLine = started + (finished ? ' → ' + finished : ' · ' + t('tasks.progress.inProgress'));
      }
      if (step.started_at && step.finished_at) {
        var duration = Math.max(0, step.finished_at - step.started_at);
        metaLine += ' · ' + (duration < 1000 ? '&lt;1s' : Math.round(duration / 1000) + 's');
      }
      var attempts = Number(step.attempts) || 0;
      var title = I18N.messages['process.step.' + step.key] || step.label || step.key;
      html += '<li class="process-step is-' + status + '">'
        + '<span class="process-marker">' + marker + '</span>'
        + '<div>'
        +   '<div class="process-step-title"><span>' + esc(title) + '</span>'
        +     (attempts > 0 ? '<span class="process-attempts">' + esc(tn('process.attempts', attempts)) + '</span>' : '')
        +   '</div>'
        +   '<p class="process-step-detail">' + esc(step.detail || (status === 'pending' ? t('process.pendingStep') : '')) + '</p>'
        +   (metaLine ? '<div class="process-step-meta">' + metaLine + '</div>' : '')
        + '</div>'
        + '</li>';
    }
    els.processTimeline.innerHTML = html;
  }

  /// A retry only makes sense when the failure may be transient.
  function retryable(error) {
    return !error || !error.status || error.status >= 500 || error.status === 408 || error.status === 429 || error.code === 'timeout' || error.code === 'network';
  }

  async function triggerTask(id, action) {
    var task = findTask(id);
    if (!task || isTaskBusy(task)) {
      return;
    }
    // Mark the request as in flight before awaiting so a double click
    // cannot start the same operation twice.
    store.inFlight.add(id);
    renderTasks();
    try {
      var result = await api('/api/tasks/' + encodeURIComponent(id) + '/' + action, { method: 'POST' });
      store.pending.set(id, { started: serverNow(), seenBusy: false, action: action });
      showSnackbar(result.message || t('tasks.snackbar.' + (action === 'check' ? 'checkStarted' : 'updateStarted'), { name: task.name }), t('common.viewLogs'), openLogs);
      scheduleRefresh(350);
    } catch (error) {
      if (retryable(error)) {
        showSnackbar(error.message, t('common.retry'), function () { triggerTask(id, action); });
      } else {
        showSnackbar(error.message, t('common.close'), null);
      }
      refreshStatus();
    } finally {
      store.inFlight.delete(id);
      renderTasks();
    }
  }

  async function triggerCheckAll() {
    if (store.pendingCheckAll || (store.system && store.system.checking_all)) {
      return;
    }
    setButtonLoading(els.checkAllButton, true);
    try {
      var result = await api('/api/check-all', { method: 'POST' });
      store.pendingCheckAll = true;
      store.checkAllSeenBusy = false;
      store.checkAllStarted = serverNow();
      setSystemChip('is-busy', 'overview.chip.checking');
      showSnackbar(result.message || t('tasks.snackbar.checkAllStarted'), t('common.viewLogs'), openLogs);
      scheduleRefresh(400);
    } catch (error) {
      setButtonLoading(els.checkAllButton, false);
      showSnackbar(error.message, retryable(error) ? t('common.retry') : t('common.close'), retryable(error) ? triggerCheckAll : null);
    }
    updateTopButton();
  }

  function updateTopButton() {
    var busy = store.pendingCheckAll || Boolean(store.system && store.system.checking_all);
    els.checkAllButton.classList.toggle('is-loading', busy);
    els.checkAllButton.disabled = busy;
  }

  function updateBatchButton() {
    var busy = store.pendingBatch || Boolean(store.system && store.system.batch_active);
    els.batchButton.classList.toggle('is-loading', busy);
    els.batchButton.disabled = busy;
    els.restartBadge.classList.toggle('is-loading', busy);
    if (els.batchDialog.open) {
      els.batchSubmitButton.disabled = busy || !canWrite();
    }
  }

  function renderRestartBadge() {
    var count = store.system && typeof store.system.scheduled_restart_count === 'number'
      ? store.system.scheduled_restart_count
      : (store.restarts || []).filter(function (item) { return item.status === 'pending'; }).length;
    if (count > 0) {
      els.restartBadge.style.display = 'inline-flex';
      els.restartBadgeText.textContent = tn('tasks.restartBadge', count);
    } else {
      els.restartBadge.style.display = 'none';
    }
  }

  function setButtonLoading(button, loading) {
    if (!button) {
      return;
    }
    button.classList.toggle('is-loading', loading);
    button.disabled = loading;
  }

  function providerSourceUrl(provider, source) {
    if (provider === 'modrinth') {
      return 'https://modrinth.com/project/' + encodeURIComponent(source);
    }
    if (provider === 'curseforge') {
      return 'https://www.curseforge.com/projects/' + encodeURIComponent(source);
    }
    if (provider === 'spigot') {
      return 'https://www.spigotmc.org/resources/' + encodeURIComponent(source) + '/';
    }
    var parts = String(source || '').split('/');
    return 'https://github.com/' + encodeURIComponent(parts[0] || '') + '/' + encodeURIComponent(parts[1] || '');
  }

  function shortId(value) {
    var text = String(value || '');
    if (text.length <= 14) {
      return text || t('common.instanceNotSet');
    }
    return text.slice(0, 8) + '…' + text.slice(-4);
  }

  // Formatting ----------------------------------------------------------------

  function formatTime(value) {
    if (!value) {
      return '—';
    }
    var date = new Date(value);
    if (Number.isNaN(date.getTime())) {
      return '—';
    }
    return date.toLocaleTimeString(I18N.lang, { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' });
  }

  function formatRelative(value) {
    if (!value) {
      return '—';
    }
    var delta = serverNow() - value;
    var magnitude = Math.abs(delta);
    var rtf = I18N.relativeFormat;
    if (!rtf) {
      return formatDateTime(value);
    }
    var past = delta > 0 ? -1 : 1;
    if (magnitude < 10000) {
      return rtf.format(0, 'second');
    }
    if (magnitude < 60000) {
      return rtf.format(past * Math.round(magnitude / 1000), 'second');
    }
    if (magnitude < 3600000) {
      return rtf.format(past * Math.round(magnitude / 60000), 'minute');
    }
    if (magnitude < 86400000) {
      return rtf.format(past * Math.round(magnitude / 3600000), 'hour');
    }
    if (magnitude < 7 * 86400000) {
      return rtf.format(past * Math.round(magnitude / 86400000), 'day');
    }
    return formatDateTime(value);
  }

  function formatUptime(seconds) {
    var value = Math.max(0, Number(seconds) || 0);
    var days = Math.floor(value / 86400);
    var hours = Math.floor((value % 86400) / 3600);
    var minutes = Math.floor((value % 3600) / 60);
    if (days > 0) {
      return t('time.daysHours', { d: formatNumber(days), h: formatNumber(hours) });
    }
    if (hours > 0) {
      return t('time.hoursMinutes', { h: formatNumber(hours), m: formatNumber(minutes) });
    }
    return t('time.minutes', { m: formatNumber(minutes) });
  }

  function formatCountdown(seconds) {
    var value = Math.max(0, Number(seconds) || 0);
    var hours = Math.floor(value / 3600);
    var minutes = Math.floor((value % 3600) / 60);
    var secs = value % 60;
    var mm = String(minutes).padStart(2, '0');
    var ss = String(secs).padStart(2, '0');
    if (hours > 0) {
      return String(hours) + ':' + mm + ':' + ss;
    }
    return mm + ':' + ss;
  }

  function formatBytes(value) {
    var bytes = Number(value) || 0;
    if (bytes < 1024) {
      return formatNumber(bytes) + ' B';
    }
    if (bytes < 1024 * 1024) {
      return (bytes / 1024).toFixed(1) + ' KB';
    }
    if (bytes < 1024 * 1024 * 1024) {
      return (bytes / (1024 * 1024)).toFixed(1) + ' MB';
    }
    return (bytes / (1024 * 1024 * 1024)).toFixed(2) + ' GB';
  }

  function platformLabel(type) {
    return {
      github: 'GitHub',
      modrinth: 'Modrinth',
      curseforge: 'CurseForge',
      spigot: 'SpigotMC'
    }[type] || 'GitHub';
  }

  function formatDateTime(value) {
    if (!value) {
      return '—';
    }
    var date = new Date(value);
    if (Number.isNaN(date.getTime())) {
      return '—';
    }
    return date.toLocaleString(I18N.lang, {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false
    });
  }

  function localDateTimeValue(value) {
    var date = new Date(value);
    if (Number.isNaN(date.getTime())) {
      return '';
    }
    var year = date.getFullYear();
    var month = String(date.getMonth() + 1).padStart(2, '0');
    var day = String(date.getDate()).padStart(2, '0');
    var hour = date.getHours().padStart(2, '0');
    var minute = date.getMinutes().padStart(2, '0');
    return year + '-' + month + '-' + day + 'T' + hour + ':' + minute;
  }

  // Batch deployment ----------------------------------------------------------

  async function openBatchDialog() {
    if (els.batchDialog.open) {
      return;
    }
    // Always read the configuration afresh so the plan is based on what is
    // stored now, not on a copy loaded when the page opened.
    await loadConfig();
    if (!store.config) {
      showSnackbar(t('batch.configPending'), t('common.close'), null);
      return;
    }
    if (els.batchDialog.open) {
      return;
    }
    clearFormError(els.batchFormError);
    markField('field-batch-restart-at', false);
    renderBatchTasks();
    var defaultAt = new Date(Date.now() + 15 * 60000);
    defaultAt.setSeconds(0, 0);
    defaultAt.setMinutes(Math.ceil(defaultAt.getMinutes() / 5) * 5);
    els.batchRestartAt.value = localDateTimeValue(defaultAt.getTime());
    renderRestartList();
    els.batchDialog.showModal();
    updateBatchButton();
  }

  function renderBatchTasks() {
    var tasks = (store.config.tasks || []).filter(function (task) { return task.enabled !== false; });
    if (!tasks.length) {
      els.batchTaskList.innerHTML = '<div class="batch-empty">' + esc(t('batch.noTasks')) + '</div>';
      els.batchSelectAll.checked = false;
      updateBatchSelection();
      return;
    }
    els.batchTaskList.innerHTML = tasks.map(function (task) {
      return '<label class="batch-task">'
        + '<input type="checkbox" value="' + esc(task.id) + '"' + (canWrite() ? ' checked' : ' disabled') + '>'
        + '<span class="batch-task-main"><span class="batch-task-name">' + esc(task.name) + '</span>'
        + '<span class="batch-task-meta">' + esc(shortId(task.mcsm_instance_uuid)) + ' · ' + esc(task.mcsm_target_path) + '</span></span>'
        + '<span class="batch-task-provider">' + esc(platformLabel(task.source_type)) + '</span>'
        + '</label>';
    }).join('');
    els.batchSelectAll.checked = canWrite();
    els.batchSelectAll.disabled = !canWrite();
    updateBatchSelection();
  }

  function selectedBatchIds() {
    return Array.prototype.slice.call(els.batchTaskList.querySelectorAll('input[type="checkbox"]:checked')).map(function (input) {
      return input.value;
    });
  }

  function updateBatchSelection() {
    var all = Array.prototype.slice.call(els.batchTaskList.querySelectorAll('input[type="checkbox"]'));
    var selected = selectedBatchIds();
    els.batchSelectedCount.textContent = tn('batch.selectedCount', selected.length);
    els.batchSelectAll.checked = all.length > 0 && selected.length === all.length;
    els.batchSelectAll.indeterminate = selected.length > 0 && selected.length < all.length;
  }

  function toggleAllBatchTasks() {
    var checked = els.batchSelectAll.checked;
    Array.prototype.forEach.call(els.batchTaskList.querySelectorAll('input[type="checkbox"]'), function (input) {
      input.checked = checked;
    });
    updateBatchSelection();
  }

  async function onBatchSubmit(event) {
    event.preventDefault();
    clearFormError(els.batchFormError);
    var ids = selectedBatchIds();
    if (!ids.length) {
      showFormError(els.batchFormError, els.batchFormErrorText, t('batch.selectOne'));
      return;
    }
    var restartAt = els.batchRestartAt.value ? new Date(els.batchRestartAt.value).getTime() : NaN;
    var restartAtOk = Number.isFinite(restartAt) && restartAt > serverNow() + 5000;
    markField('field-batch-restart-at', !restartAtOk);
    if (!restartAtOk) {
      showFormError(els.batchFormError, els.batchFormErrorText, t('batch.timeTooSoon'));
      return;
    }
    setButtonLoading(els.batchSubmitButton, true);
    try {
      var result = await api('/api/batch/update', {
        method: 'POST',
        body: JSON.stringify({
          task_ids: ids,
          restart_at: restartAt,
          restart_mode: els.batchRestartMode.value
        })
      });
      store.pendingBatch = true;
      store.batchSeenActive = false;
      store.batchStarted = serverNow();
      els.batchDialog.close();
      showSnackbar(result.message || t('batch.snackbar.started', { n: formatNumber(ids.length) }), t('common.viewLogs'), openLogs);
      scheduleRefresh(400);
    } catch (error) {
      if (els.batchDialog.open) {
        showFormError(els.batchFormError, els.batchFormErrorText, error.message);
      } else {
        showSnackbar(error.message, t('common.close'), null);
      }
    } finally {
      setButtonLoading(els.batchSubmitButton, false);
      updateBatchButton();
    }
  }

  function renderRestartList() {
    var items = (store.restarts || []).slice().sort(function (left, right) {
      var leftPending = left.status === 'pending' ? 0 : 1;
      var rightPending = right.status === 'pending' ? 0 : 1;
      if (leftPending !== rightPending) return leftPending - rightPending;
      return left.restart_at - right.restart_at;
    }).slice(0, 8);
    if (!items.length) {
      els.restartList.innerHTML = '<div class="scheduled-empty">' + esc(t('batch.emptyRestarts')) + '</div>';
      return;
    }
    els.restartList.innerHTML = items.map(function (restart) {
      var failed = restart.status === 'failed';
      var pending = restart.status === 'pending';
      var subtitle = formatDateTime(restart.restart_at) + ' · ' + t(restart.restart_mode === 'stop_then_open' ? 'batch.mode.stopThenOpen' : 'batch.mode.restart') + ' · ' + t('batch.status.' + (restart.status || 'pending'));
      if (restart.last_error) {
        subtitle += ' · ' + restart.last_error;
      }
      return '<div class="scheduled-item' + (failed ? ' is-failed' : '') + '">'
        + '<span class="scheduled-icon" aria-hidden="true">' + icon(pending ? 'clock' : (failed ? 'alert' : 'check')) + '</span>'
        + '<span class="scheduled-main"><span class="scheduled-title">' + esc(restart.instance_label || shortId(restart.instance_uuid)) + '</span>'
        + '<span class="scheduled-meta" title="' + esc(subtitle) + '">' + esc(subtitle) + '</span></span>'
        + (pending && canWrite() ? '<button type="button" class="btn btn-ghost btn-sm" data-cancel-restart="' + esc(restart.id) + '">' + esc(t('common.cancel')) + '</button>' : '')
        + '</div>';
    }).join('');
  }

  async function onRestartListClick(event) {
    var button = event.target.closest('[data-cancel-restart]');
    if (!button) {
      return;
    }
    var id = button.getAttribute('data-cancel-restart');
    var restart = (store.restarts || []).find(function (item) { return item.id === id; });
    var confirmed = await showConfirm(
      t('batch.cancelConfirm.title'),
      t('batch.cancelConfirm.body', { instance: restart ? (restart.instance_label || shortId(restart.instance_uuid)) : t('batch.thisInstance') }),
      t('batch.cancelConfirm.action')
    );
    if (!confirmed) {
      return;
    }
    try {
      await api('/api/restarts/' + encodeURIComponent(id), { method: 'DELETE' });
      await refreshStatus();
      renderRestartList();
      showSnackbar(t('batch.cancelled'), t('common.close'), null);
    } catch (error) {
      showSnackbar(error.message, t('common.close'), null);
    }
  }

  // Configuration -------------------------------------------------------------

  async function loadConfig(options) {
    try {
      var response = await api('/api/config');
      store.config = response.config;
      store.meta = response.meta;
      if (store.config && store.config.tasks) {
        els.taskCountBadge.textContent = formatNumber(store.config.tasks.length);
      }
      if (els.settingsDialog.open) {
        populateSettings();
      }
    } catch (error) {
      if (!(options && options.silent)) {
        showSnackbar(t('config.loadFailed', { error: error.message }), t('common.retry'), function () { loadConfig(); });
      }
    }
  }

  async function openTaskDialog(id) {
    if (els.taskDialog.open) {
      return;
    }
    await loadConfig({ silent: true });
    if (!store.config) {
      showSnackbar(t('batch.configPending'), t('common.close'), null);
      return;
    }
    if (els.taskDialog.open) {
      return;
    }
    resetTaskForm();
    var task = id ? findConfigTask(id) : null;
    if (task) {
      els.taskDialogTitle.textContent = t('task.edit');
      els.taskForm.setAttribute('data-edit-id', task.id);
      els.taskName.value = task.name || '';
      els.taskSourceType.value = task.source_type || 'github';
      els.taskRepo.value = task.source || task.github_repo || '';
      els.taskRegex.value = task.asset_regex || '';
      els.taskGameVersions.value = (task.game_versions || []).join(', ');
      els.taskLoaders.value = (task.loaders || []).join(', ');
      els.taskCleanupOld.checked = Boolean(task.cleanup_old);
      els.taskCleanupRegex.value = task.cleanup_regex || '';
      els.taskDaemon.value = task.mcsm_daemon_id || '';
      els.taskInstance.value = task.mcsm_instance_uuid || '';
      els.taskTarget.value = task.mcsm_target_path || '';
      els.taskRestart.checked = task.restart !== false;
      els.taskPrerelease.checked = Boolean(task.include_prerelease);
      els.taskEnabled.checked = task.enabled !== false;
      setCategory(task.category || 'auto');
      els.taskDeleteButton.style.display = 'inline-flex';
    } else {
      els.taskDialogTitle.textContent = t('task.new');
      els.taskForm.setAttribute('data-edit-id', '');
      els.taskSourceType.value = 'github';
      els.taskRestart.checked = true;
      els.taskPrerelease.checked = false;
      els.taskEnabled.checked = true;
      els.taskCleanupOld.checked = false;
      setCategory('auto');
      els.taskDeleteButton.style.display = 'none';
    }
    updateSourceUi();
    clearFormError(els.taskFormError);
    els.taskDialog.showModal();
    window.setTimeout(function () { els.taskName.focus(); }, 80);
  }

  function findConfigTask(id) {
    if (!store.config || !store.config.tasks) {
      return null;
    }
    for (var index = 0; index < store.config.tasks.length; index += 1) {
      if (store.config.tasks[index].id === id) {
        return store.config.tasks[index];
      }
    }
    return null;
  }

  function resetTaskForm() {
    els.taskForm.reset();
    setCategory('auto');
    updateSourceUi();
    Array.prototype.forEach.call(els.taskForm.querySelectorAll('.field'), function (field) {
      field.classList.remove('has-error');
    });
    clearFormError(els.taskFormError);
    setButtonLoading(els.taskSubmitButton, false);
    els.taskDeleteButton.disabled = false;
  }

  function setCategory(value) {
    var radio = document.querySelector('input[name="taskCategory"][value="' + value + '"]');
    if (!radio) {
      radio = document.getElementById('cat-auto');
    }
    if (radio) {
      radio.checked = true;
    }
  }

  function getCategory() {
    var checked = document.querySelector('input[name="taskCategory"]:checked');
    return checked ? checked.value : 'auto';
  }

  function updateSourceUi() {
    var type = els.taskSourceType.value || 'github';
    var isGithub = type === 'github';
    var isModrinth = type === 'modrinth';
    var isCurseforge = type === 'curseforge';
    var isSpigot = type === 'spigot';
    els.taskSourceLabel.textContent = t('task.source.' + type);
    els.taskRepo.placeholder = t('task.source.' + type + '.placeholder');
    els.taskSourceHint.textContent = t('task.source.' + type + '.hint');
    els.taskSourceError.textContent = t(type === 'github' ? 'task.source.error.github' : ((isSpigot || isCurseforge) ? 'task.source.error.numeric' : 'task.source.error.modrinth'));
    els.taskPlatformFilters.style.display = (isModrinth || isCurseforge) ? '' : 'none';
    document.getElementById('field-task-regex').style.display = isSpigot ? 'none' : '';
    els.taskPrereleaseRow.style.display = isSpigot ? 'none' : '';
  }

  function splitList(value) {
    var seen = {};
    return String(value || '').split(',').map(function (item) {
      return item.trim();
    }).filter(function (item) {
      if (!item) return false;
      var key = item.toLowerCase();
      if (seen[key]) return false;
      seen[key] = true;
      return true;
    });
  }

  /// Empty input is not a number; silently treating it as 0 would save a
  /// wrong value.
  function parseNumber(value) {
    var text = String(value === undefined || value === null ? '' : value).trim();
    return text === '' ? NaN : Number(text);
  }

  function onTaskSubmit(event) {
    event.preventDefault();
    if (!store.config) {
      return;
    }
    clearFormError(els.taskFormError);
    var valid = true;
    var name = els.taskName.value.trim();
    var sourceType = els.taskSourceType.value || 'github';
    var source = els.taskRepo.value.trim();
    var regex = els.taskRegex.value.trim();
    var daemon = els.taskDaemon.value.trim();
    var instance = els.taskInstance.value.trim();
    var target = els.taskTarget.value.trim();
    var cleanupOld = els.taskCleanupOld.checked;
    var cleanupRegex = els.taskCleanupRegex.value.trim();
    var gameVersions = splitList(els.taskGameVersions.value);
    var loaders = splitList(els.taskLoaders.value);
    var category = getCategory();
    var editId = els.taskForm.getAttribute('data-edit-id') || '';
    var existing = editId ? findConfigTask(editId) : null;

    markField('field-task-name', !name);
    valid = Boolean(name) && valid;

    var sourceOk = true;
    if (sourceType === 'github') {
      var sourceParts = source.split('/');
      sourceOk = sourceParts.length === 2 && sourceParts[0].length > 0 && sourceParts[1].length > 0 && source.indexOf(' ') === -1;
    } else if (sourceType === 'modrinth') {
      sourceOk = source.length > 0 && source.indexOf('/') === -1 && source.indexOf(' ') === -1;
    } else {
      sourceOk = /^[0-9]+$/.test(source);
    }
    markField('field-task-repo', !sourceOk);
    valid = sourceOk && valid;

    var regexMissing = sourceType === 'github' && regex.length === 0;
    var regexOk = sourceType === 'spigot' ? true : !regexMissing;
    if (regexOk && regex.length > 0) {
      try {
        new RegExp(regex);
      } catch (error) {
        regexOk = false;
      }
    }
    els.taskRegexError.textContent = t(regexMissing ? 'task.regex.required' : 'task.regex.error');
    markField('field-task-regex', !regexOk);
    valid = regexOk && valid;

    var cleanupRegexOk = true;
    if (cleanupRegex.length > 0) {
      try {
        new RegExp(cleanupRegex);
      } catch (error) {
        cleanupRegexOk = false;
      }
    }
    markField('field-task-cleanup-regex', !cleanupRegexOk);
    valid = cleanupRegexOk && valid;

    markField('field-task-daemon', !daemon);
    markField('field-task-instance', !instance);
    valid = Boolean(daemon) && Boolean(instance) && valid;

    if (target.length > 0) {
      while (target.charAt(0) === '/') {
        target = target.slice(1);
      }
      target = '/' + target;
    }
    var targetTail = target.split('/').pop();
    var targetIsDir = target.endsWith('/') || (targetTail && targetTail.indexOf('.') === -1);
    var targetOk = target.length > 1 && target.indexOf('..') === -1;
    if (cleanupOld && !targetIsDir) {
      targetOk = false;
      showFormError(els.taskFormError, els.taskFormErrorText, t('task.cleanupDirError'));
    }
    markField('field-task-target', !targetOk);
    valid = targetOk && valid;

    if (!valid) {
      if (!els.taskFormError.classList.contains('is-visible')) {
        showFormError(els.taskFormError, els.taskFormErrorText, t('settings.fixFields'));
      }
      return;
    }

    var task = {
      id: existing ? existing.id : '',
      name: name,
      enabled: els.taskEnabled.checked,
      source_type: sourceType,
      source: source,
      asset_regex: sourceType === 'spigot' ? '' : regex,
      include_prerelease: els.taskPrerelease.checked,
      game_versions: gameVersions,
      loaders: loaders,
      mcsm_daemon_id: daemon,
      mcsm_instance_uuid: instance,
      mcsm_target_path: target,
      restart: els.taskRestart.checked,
      cleanup_old: cleanupOld,
      cleanup_regex: cleanupRegex
    };
    if (category !== 'auto') {
      task.category = category;
    }
    if (existing && existing.restart_mode) {
      task.restart_mode = existing.restart_mode;
    }

    var tasks = store.config.tasks ? store.config.tasks.slice() : [];
    var replaced = false;
    for (var index = 0; index < tasks.length; index += 1) {
      if (existing && tasks[index].id === existing.id) {
        tasks[index] = task;
        replaced = true;
        break;
      }
    }
    if (!replaced) {
      tasks.push(task);
    }
    saveConfiguration(buildConfigPayload(tasks), els.taskDialog, els.taskFormError, els.taskFormErrorText, els.taskSubmitButton, function () {
      showSnackbar(t('task.saved'), t('common.viewLogs'), openLogs);
    });
  }

  async function onTaskDelete() {
    var editId = els.taskForm.getAttribute('data-edit-id');
    if (!editId || !store.config) {
      return;
    }
    var task = findTask(editId);
    if (task && isTaskBusy(task)) {
      showSnackbar(t('task.busyDelete'), t('common.close'), null);
      return;
    }
    var configTask = findConfigTask(editId);
    var confirmed = await showConfirm(
      t('task.deleteConfirm.title'),
      t('task.deleteConfirm.body', { name: task ? task.name : (configTask ? configTask.name : editId) }),
      t('task.delete')
    );
    if (!confirmed) {
      return;
    }
    var tasks = (store.config.tasks || []).filter(function (item) { return item.id !== editId; });
    setButtonLoading(els.taskDeleteButton, true);
    await saveConfiguration(buildConfigPayload(tasks), els.taskDialog, els.taskFormError, els.taskFormErrorText, els.taskDeleteButton, function () {
      showSnackbar(t('task.deleted'), t('common.close'), null);
    });
  }

  /// Posts a complete configuration, closing `dialog` on success. A stale
  /// copy (changed elsewhere meanwhile) is rejected by the server; the
  /// cached copy is dropped so the next attempt starts from the current one.
  async function saveConfiguration(payload, dialog, errorBox, errorText, button, onSuccess) {
    setButtonLoading(button, true);
    try {
      var response = await api('/api/config', { method: 'POST', body: JSON.stringify(payload) });
      store.config = response.config;
      store.meta = response.meta;
      setButtonLoading(button, false);
      if (dialog && dialog.open) {
        dialog.close();
      }
      await refreshStatus();
      onSuccess();
    } catch (error) {
      setButtonLoading(button, false);
      if (error.code === 'config_stale') {
        store.config = null;
      }
      if (dialog && dialog.open) {
        showFormError(errorBox, errorText, error.message);
      } else {
        showSnackbar(error.message, t('common.close'), null);
      }
    }
  }

  async function openSettings() {
    if (!canConfigure()) {
      return;
    }
    if (els.settingsDialog.open) {
      return;
    }
    await loadConfig({ silent: true });
    if (!store.config) {
      showSnackbar(t('batch.configPending'), t('common.close'), null);
      return;
    }
    if (els.settingsDialog.open) {
      return;
    }
    populateSettings();
    clearFormError(els.settingsFormError);
    els.settingsDialog.showModal();
  }

  function populateSettings() {
    var config = store.config;
    if (!config) {
      return;
    }
    els.settingsInterval.value = String(config.server.poll_interval_secs);
    els.settingsBaseUrl.value = config.mcsm.base_url || '';
    els.settingsApiKey.value = '';
    els.settingsDaemonScheme.value = config.mcsm.daemon_scheme || '';
    els.settingsTimeout.value = String(config.mcsm.timeout_secs);
    els.settingsApiInterval.value = String(config.mcsm.api_min_interval_ms == null ? 800 : config.mcsm.api_min_interval_ms);
    els.settingsApiRetries.value = String(config.mcsm.api_retry_attempts == null ? 4 : config.mcsm.api_retry_attempts);
    els.settingsUrlThreshold.value = String(config.mcsm.url_download_threshold_mb == null ? 8 : config.mcsm.url_download_threshold_mb);
    els.settingsRestartMode.value = config.mcsm.restart_mode || 'restart';
    els.settingsInsecure.checked = Boolean(config.mcsm.accept_invalid_certs);
    els.settingsGithubToken.value = '';
    els.settingsGithubApi.value = config.github.api_base || 'https://api.github.com';
    els.settingsCurseforgeKey.value = '';
    var curseforgeSet = Boolean(config.providers && config.providers.curseforge_api_key_set);
    els.curseforgeKeyHint.textContent = curseforgeSet ? t('settings.curseforgeKey.keep') : t('settings.curseforgeKey.hint');
    els.settingsCurseforgeKey.placeholder = curseforgeSet ? t('common.key.set') : t('settings.curseforgeKey.placeholder');
    els.settingsPath.textContent = store.meta ? store.meta.config_path : '—';
    var apiKeySet = Boolean(config.mcsm.api_key_set);
    els.apiKeyHint.textContent = apiKeySet ? t('settings.apiKey.keep') : t('settings.apiKey.unset');
    els.settingsApiKey.placeholder = apiKeySet ? t('common.key.set') : t('settings.apiKey.placeholder');
    var tokenSet = Boolean(config.github.token_set);
    els.githubTokenHint.textContent = tokenSet ? t('settings.githubToken.keep') : t('settings.githubToken.anon');
    els.settingsGithubToken.placeholder = tokenSet ? t('common.key.set') : t('settings.githubToken.placeholder');
    Array.prototype.forEach.call(els.settingsForm.querySelectorAll('.field'), function (field) {
      field.classList.remove('has-error');
    });
    setButtonLoading(els.settingsSubmitButton, false);
  }

  function onSettingsSubmit(event) {
    event.preventDefault();
    if (!store.config) {
      return;
    }
    clearFormError(els.settingsFormError);
    var valid = true;
    var interval = parseNumber(els.settingsInterval.value);
    var timeout = parseNumber(els.settingsTimeout.value);
    var apiInterval = parseNumber(els.settingsApiInterval.value);
    var apiRetries = parseNumber(els.settingsApiRetries.value);
    var urlThreshold = parseNumber(els.settingsUrlThreshold.value);
    var baseUrl = els.settingsBaseUrl.value.trim();
    var githubApi = els.settingsGithubApi.value.trim();

    var intervalOk = Number.isInteger(interval) && interval >= 30 && interval <= 86400;
    markField('field-settings-interval', !intervalOk);
    valid = intervalOk && valid;

    var timeoutOk = Number.isInteger(timeout) && timeout >= 10 && timeout <= 1800;
    markField('field-settings-timeout', !timeoutOk);
    valid = timeoutOk && valid;

    var apiIntervalOk = Number.isInteger(apiInterval) && apiInterval >= 0 && apiInterval <= 5000;
    markField('field-settings-api-interval', !apiIntervalOk);
    valid = apiIntervalOk && valid;

    var apiRetriesOk = Number.isInteger(apiRetries) && apiRetries >= 1 && apiRetries <= 10;
    markField('field-settings-api-retries', !apiRetriesOk);
    valid = apiRetriesOk && valid;

    var urlThresholdOk = Number.isInteger(urlThreshold) && urlThreshold >= 0 && urlThreshold <= 4096;
    markField('field-settings-url-threshold', !urlThresholdOk);
    valid = urlThresholdOk && valid;

    var baseUrlOk = isValidHttpUrl(baseUrl);
    markField('field-settings-baseurl', !baseUrlOk);
    valid = baseUrlOk && valid;

    var githubApiOk = isValidHttpUrl(githubApi);
    markField('field-settings-githubapi', !githubApiOk);
    valid = githubApiOk && valid;

    if (!valid) {
      showFormError(els.settingsFormError, els.settingsFormErrorText, t('settings.fixFields'));
      return;
    }

    var config = store.config;
    var payload = buildConfigPayload(config.tasks || []);
    payload.server.poll_interval_secs = interval;
    payload.mcsm.base_url = baseUrl;
    payload.mcsm.api_key = els.settingsApiKey.value.trim();
    payload.mcsm.timeout_secs = timeout;
    payload.mcsm.restart_mode = els.settingsRestartMode.value;
    payload.mcsm.daemon_scheme = els.settingsDaemonScheme.value || null;
    payload.mcsm.accept_invalid_certs = els.settingsInsecure.checked;
    payload.mcsm.api_min_interval_ms = apiInterval;
    payload.mcsm.api_retry_attempts = apiRetries;
    payload.mcsm.url_download_threshold_mb = urlThreshold;
    payload.github.api_base = githubApi;
    payload.github.token = els.settingsGithubToken.value.trim();
    payload.providers.curseforge_api_key = els.settingsCurseforgeKey.value.trim();
    saveConfiguration(payload, els.settingsDialog, els.settingsFormError, els.settingsFormErrorText, els.settingsSubmitButton, function () {
      showSnackbar(t('settings.saved'), t('common.viewLogs'), openLogs);
    });
  }

  /// The whole configuration as the server expects it, with the revision
  /// it was read under so stale writes are detected. Secrets are left
  /// empty, which the server takes as "keep the stored one".
  function buildConfigPayload(tasks) {
    var config = store.config;
    return {
      revision: store.meta && store.meta.revision ? store.meta.revision : undefined,
      server: {
        bind: config.server.bind,
        poll_interval_secs: config.server.poll_interval_secs,
        state_file: config.server.state_file,
        log_history: config.server.log_history
      },
      mcsm: {
        base_url: config.mcsm.base_url,
        api_key: '',
        timeout_secs: config.mcsm.timeout_secs,
        restart_mode: config.mcsm.restart_mode,
        daemon_scheme: config.mcsm.daemon_scheme || null,
        accept_invalid_certs: Boolean(config.mcsm.accept_invalid_certs),
        api_min_interval_ms: config.mcsm.api_min_interval_ms == null ? 800 : config.mcsm.api_min_interval_ms,
        api_retry_attempts: config.mcsm.api_retry_attempts == null ? 4 : config.mcsm.api_retry_attempts,
        url_download_threshold_mb: config.mcsm.url_download_threshold_mb == null ? 8 : config.mcsm.url_download_threshold_mb,
        allowed_daemon_hosts: config.mcsm.allowed_daemon_hosts || [],
        cleanup_max_files: config.mcsm.cleanup_max_files == null ? 5 : config.mcsm.cleanup_max_files
      },
      github: {
        api_base: config.github.api_base,
        token: ''
      },
      providers: {
        modrinth_base: config.providers.modrinth_base,
        curseforge_base: config.providers.curseforge_base,
        curseforge_api_key: '',
        spiget_base: config.providers.spiget_base
      },
      sso: config.sso || {},
      tasks: tasks
    };
  }

  function isValidHttpUrl(value) {
    try {
      var parsed = new URL(value);
      return parsed.protocol === 'http:' || parsed.protocol === 'https:';
    } catch (error) {
      return false;
    }
  }

  function markField(id, hasError) {
    var field = document.getElementById(id);
    if (field) {
      field.classList.toggle('has-error', Boolean(hasError));
    }
  }

  function showFormError(container, textElement, message) {
    if (!container || !textElement) {
      return;
    }
    textElement.textContent = message;
    container.classList.add('is-visible');
  }

  function clearFormError(container) {
    if (container) {
      container.classList.remove('is-visible');
    }
  }

  function showConfirm(title, message, confirmLabel) {
    return new Promise(function (resolve) {
      if (store.confirmResolver) {
        // The previous question is abandoned; its promise answers "no".
        var previous = store.confirmResolver;
        store.confirmResolver = null;
        previous(false);
      }
      store.confirmResolver = resolve;
      els.confirmTitle.textContent = title;
      els.confirmMessage.textContent = message;
      els.confirmAccept.textContent = confirmLabel || t('common.confirm');
      // `close()` fires its event asynchronously, which would resolve the
      // new promise; an open dialog is therefore reused, not reopened.
      if (!els.confirmDialog.open) {
        els.confirmDialog.showModal();
      }
    });
  }

  function resolveConfirm(value) {
    var resolver = store.confirmResolver;
    store.confirmResolver = null;
    if (els.confirmDialog.open) {
      els.confirmDialog.close();
    }
    if (resolver) {
      resolver(value);
    }
  }

  // Messages are queued so that several events in one poll do not replace
  // each other.
  function showSnackbar(message, actionLabel, action) {
    store.snackQueue.push({ message: message, actionLabel: actionLabel, action: typeof action === 'function' ? action : null });
    if (!store.snackShowing) {
      nextSnackbar();
    }
  }

  function nextSnackbar() {
    window.clearTimeout(store.snackTimer);
    var item = store.snackQueue.shift();
    if (!item) {
      store.snackShowing = false;
      els.snackbar.classList.remove('is-visible');
      store.snackAction = null;
      return;
    }
    store.snackShowing = true;
    els.snackbarText.textContent = item.message;
    store.snackAction = item.action;
    if (item.action && item.actionLabel) {
      els.snackbarAction.style.display = 'inline-flex';
      els.snackbarAction.textContent = item.actionLabel;
    } else {
      els.snackbarAction.style.display = 'none';
    }
    els.snackbar.classList.add('is-visible');
    store.snackTimer = window.setTimeout(nextSnackbar, SNACKBAR_MS);
  }

  function hideSnackbar() {
    window.clearTimeout(store.snackTimer);
    els.snackbar.classList.remove('is-visible');
    store.snackAction = null;
  }

  function pauseSnackbar(paused) {
    if (store.snackPaused === paused || !store.snackShowing) {
      return;
    }
    store.snackPaused = paused;
    if (paused) {
      window.clearTimeout(store.snackTimer);
    } else {
      store.snackTimer = window.setTimeout(nextSnackbar, SNACKBAR_MS);
    }
  }

  // Live log ------------------------------------------------------------------

  function openLogs() {
    if (store.logCollapsed) {
      store.logCollapsed = false;
      applyLogState();
    }
    window.setTimeout(function () {
      els.logBody.scrollTop = els.logBody.scrollHeight;
    }, 220);
  }

  function restoreLogState() {
    try {
      store.logCollapsed = window.localStorage.getItem('mcsm.logCollapsed') === 'true';
    } catch (error) {
      store.logCollapsed = false;
    }
    applyLogState();
  }

  function toggleLogs() {
    store.logCollapsed = !store.logCollapsed;
    applyLogState();
    try {
      window.localStorage.setItem('mcsm.logCollapsed', store.logCollapsed ? 'true' : 'false');
    } catch (error) {
      // localStorage is optional in hardened browsers.
    }
  }

  function applyLogState() {
    els.logDock.classList.toggle('is-collapsed', store.logCollapsed);
    var label = store.logCollapsed ? t('logs.expand.aria') : t('logs.collapse.aria');
    els.toggleLogsButton.setAttribute('aria-label', label);
    els.toggleLogsButton.title = t('logs.toggle.title');
    els.logToggleIcon.innerHTML = '<use href="#i-' + (store.logCollapsed ? 'chevron-up' : 'chevron-down') + '"></use>';
    syncLogMetrics();
  }

  function syncLogMetrics() {
    if (!els.logDock) {
      return;
    }
    var height = els.logDock.offsetHeight;
    document.documentElement.style.setProperty('--log-dock-height', height + 'px');
  }

  function logEmptyHtml(text) {
    return '<div class="log-empty" id="logEmpty">' + icon('terminal', 'icon-sm') + '<span data-log-empty>' + esc(text) + '</span></div>';
  }

  function setLogCount(count) {
    store.logCount = count;
    els.logCount.textContent = tn('logs.count', count);
  }

  function clearLogs() {
    els.logBody.innerHTML = logEmptyHtml(t('logs.empty'));
    setLogCount(0);
  }

  /// The browser reconnects a failing `EventSource` by itself, but gives up
  /// for good on some errors (e.g. a 5xx during a restart); reopen it then.
  function connectLogs() {
    if (store.source) {
      store.source.close();
    }
    // EventSource cannot set headers, so the background marker is a query
    // parameter for the log stream.
    var source = new EventSource('/api/logs/stream?background=1');
    store.source = source;
    source.onopen = function () {
      store.logRetries = 0;
      if (store.logWasConnected && !document.getElementById('logEmpty')) {
        // Keep what is on screen; the history replay is de-duplicated by seq.
        var divider = document.createElement('div');
        divider.className = 'log-divider';
        divider.textContent = '— ' + t('logs.reconnected') + ' —';
        els.logBody.appendChild(divider);
      }
      store.logWasConnected = true;
      els.logLive.classList.remove('is-offline');
      els.logLive.textContent = 'LIVE';
    };
    source.onerror = function () {
      if (store.sessionEnded) {
        return;
      }
      els.logLive.classList.add('is-offline');
      els.logLive.textContent = 'RECONNECT';
      if (source.readyState === EventSource.CLOSED) {
        source.close();
        if (store.source === source) {
          store.source = null;
        }
        store.logRetries = Math.min(store.logRetries + 1, 6);
        window.setTimeout(function () {
          if (!store.sessionEnded) {
            connectLogs();
          }
        }, Math.min(30000, 1000 * Math.pow(2, store.logRetries)));
      }
    };
    source.onmessage = function (event) {
      try {
        appendLog(JSON.parse(event.data));
      } catch (error) {
        // Ignore malformed SSE frames.
      }
    };
  }

  function appendLog(entry) {
    if (!entry || typeof entry.message !== 'string') {
      return;
    }
    if (entry.seq) {
      if (store.seenLogSeq.has(entry.seq)) {
        return;
      }
      store.seenLogSeq.add(entry.seq);
      store.seenLogQueue.push(entry.seq);
      if (store.seenLogQueue.length > 3000) {
        var old = store.seenLogQueue.shift();
        store.seenLogSeq.delete(old);
      }
    }
    var empty = document.getElementById('logEmpty');
    if (empty && empty.parentNode) {
      empty.parentNode.removeChild(empty);
    }
    var body = els.logBody;
    var stick = body.scrollHeight - body.scrollTop - body.clientHeight < 48;
    var level = String(entry.level || 'INFO').toUpperCase();
    if (!/^(TRACE|DEBUG|INFO|WARN|ERROR)$/.test(level)) {
      level = 'INFO';
    }
    var line = document.createElement('div');
    line.className = 'log-line level-' + level;
    line.title = entry.target ? String(entry.target) : '';
    line.innerHTML = '<span class="log-time">' + esc(formatTime(entry.timestamp_ms)) + '</span>'
      + '<span class="log-level">' + level + '</span>'
      + '<span class="log-message">' + esc(entry.message) + '</span>';
    body.appendChild(line);
    while (body.childElementCount > 900) {
      body.removeChild(body.firstElementChild);
    }
    setLogCount(store.logCount + 1);
    if (stick || store.logCount < 6) {
      body.scrollTop = body.scrollHeight;
    }
  }

})();
