var toastTimer = null;
function showToast(msg) {
  var el = document.getElementById('toast');
  if (!el) return;
  el.textContent = msg;
  el.classList.add('on');
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(function () { el.classList.remove('on'); }, 2200);
}

var ICON_SUN = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>';
var ICON_MOON = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>';

function applyTheme(dark) {
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  try { localStorage.setItem('sg_site_theme', dark ? 'dark' : 'light'); } catch (e) {}
  var b = document.getElementById('bTheme');
  if (b) {
    b.innerHTML = dark ? ICON_SUN : ICON_MOON;
    b.title = dark ? '切换浅色模式' : '切换深色模式';
  }
}

(function () {
  var saved = null;
  try { saved = localStorage.getItem('sg_site_theme'); } catch (e) {}
  var sysDark = window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
  applyTheme(saved ? saved === 'dark' : sysDark);
  var b = document.getElementById('bTheme');
  if (b) b.addEventListener('click', function () {
    var nextDark = document.documentElement.dataset.theme !== 'dark';
    applyTheme(nextDark);
    showToast(nextDark ? '已切换至深色模式' : '已切换至浅色模式');
  });

  // Back to top button
  var bt = document.getElementById('bTop');
  if (bt) {
    window.addEventListener('scroll', function () {
      bt.classList.toggle('on', window.scrollY > 380);
    }, { passive: true });
    bt.addEventListener('click', function () {
      window.scrollTo({ top: 0, behavior: 'smooth' });
    });
  }
})();

function copyCmd(text, label, btnEl) {
  function markDone() {
    showToast('已复制：' + label);
    if (btnEl) {
      var orig = btnEl.dataset.orig || btnEl.textContent;
      btnEl.dataset.orig = orig;
      btnEl.textContent = '已复制 ✓';
      btnEl.classList.add('done');
      setTimeout(function () {
        btnEl.textContent = orig;
        btnEl.classList.remove('done');
      }, 1500);
    }
  }
  function fallback() {
    try {
      var ta = document.createElement('textarea');
      ta.value = text; ta.style.position = 'fixed'; ta.style.opacity = '0';
      document.body.appendChild(ta); ta.select();
      document.execCommand('copy'); document.body.removeChild(ta);
      markDone();
    } catch (e) { showToast('复制失败'); }
  }
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).then(markDone).catch(fallback);
  } else { fallback(); }
}

// Live GitHub release stats (graceful fallback)
(function () {
  function setT(id, val) {
    var el = document.getElementById(id);
    if (el && val !== undefined && val !== null && val !== '') el.textContent = String(val);
  }
  function getJSON(url) {
    return new Promise(function (resolve) {
      var done = false;
      var timer = setTimeout(function () { if (!done) { done = true; resolve(null); } }, 6000);
      try {
        fetch(url).then(function (r) { return r.ok ? r.json() : null; }).then(function (v) {
          if (!done) { done = true; clearTimeout(timer); resolve(v); }
        }).catch(function () { if (!done) { done = true; clearTimeout(timer); resolve(null); } });
      } catch (e) { if (!done) { done = true; clearTimeout(timer); resolve(null); } }
    });
  }
  try {
    var shields = 'https://img.shields.io/github/';
    getJSON(shields + 'downloads/leaves-body/HyperServo/total.json').then(function (j) { if (j && j.value) setT('ftDl', j.value); });
    getJSON(shields + 'v/release/leaves-body/HyperServo.json').then(function (j) { if (j && j.value) setT('ftVer', j.value); });
    getJSON('https://abacus.jasoncameron.dev/hit/leaves-body/HyperServo').then(function (j) { if (j && typeof j.value === 'number') setT('ftPv', j.value); });
  } catch (e) {}
})();
