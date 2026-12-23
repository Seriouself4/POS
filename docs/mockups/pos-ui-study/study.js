/* Utilidades compartidas offline para las páginas de decisión (D1-D4) */
(function () {
  'use strict';

  function syncNavLinks() {
    var vp = document.querySelector('#viewport');
    var sc = document.querySelector('#scale');
    if (!vp || !sc) return;
    var links = document.querySelectorAll('a[data-keep-params]');
    links.forEach(function (link) {
      var rawHref = link.getAttribute('data-base-href');
      if (!rawHref) {
        rawHref = link.getAttribute('href') || '';
        link.setAttribute('data-base-href', rawHref.split('?')[0]);
      }
      var target = link.getAttribute('data-base-href');
      var params = new URLSearchParams();
      params.set('viewport', vp.value);
      params.set('scale', sc.value);
      link.setAttribute('href', target + '?' + params.toString());
    });
  }

  var modalTriggers = {};

  function openModal(id, triggerEl) {
    var backdrop = document.getElementById(id);
    if (!backdrop) return;
    modalTriggers[id] = triggerEl || document.activeElement;
    backdrop.hidden = false;
    backdrop.setAttribute('aria-hidden', 'false');
    var focusable = backdrop.querySelector(
      'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'
    );
    if (focusable) {
      focusable.focus();
    }
  }

  function closeModal(id) {
    var backdrop = document.getElementById(id);
    if (!backdrop || backdrop.hidden) return;
    backdrop.hidden = true;
    backdrop.setAttribute('aria-hidden', 'true');
    var trigger = modalTriggers[id];
    if (trigger && typeof trigger.focus === 'function') {
      trigger.focus();
    }
    delete modalTriggers[id];
  }

  function bindModals() {
    document.querySelectorAll('.modal-backdrop').forEach(function (backdrop) {
      backdrop.addEventListener('click', function (event) {
        if (event.target === backdrop) {
          closeModal(backdrop.id);
        }
      });
    });

    document.querySelectorAll('[data-modal-close]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var targetId = btn.getAttribute('data-modal-close');
        closeModal(targetId);
      });
    });

    document.addEventListener('keydown', function (event) {
      if (event.key !== 'Escape') return;
      var openBackdrop = Array.from(document.querySelectorAll('.modal-backdrop')).find(function (el) {
        return !el.hidden;
      });
      if (openBackdrop) {
        event.preventDefault();
        closeModal(openBackdrop.id);
      }
    });
  }

  function checkOverflow() {
    var watches = document.querySelectorAll('[data-overflow-watch]');
    watches.forEach(function (el) {
      var targetSel = el.getAttribute('data-overflow-status');
      var statusEl = targetSel ? document.querySelector(targetSel) : null;
      if (!statusEl) return;
      var diff = Math.round(el.scrollWidth - el.clientWidth);
      if (diff > 2) {
        statusEl.className = 'overflow-alert';
        statusEl.textContent =
          'Recorte horizontal detectado en esta resolución/escala: ' +
          diff +
          ' px quedan fuera del borde derecho (offRight).';
      } else {
        statusEl.className = 'overflow-ok';
        statusEl.textContent =
          'Sin recorte horizontal en esta resolución/escala (0 px fuera de borde).';
      }
    });
  }

  function showToast(el, message, tone) {
    if (!el) return;
    el.textContent = message;
    el.className = 'toast' + (tone ? ' is-' + tone : '');
    el.hidden = false;
  }

  function downloadCSV(filename, content) {
    var blob = new Blob([content], { type: 'text/csv;charset=utf-8;' });
    var url = URL.createObjectURL(blob);
    var anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = filename;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    setTimeout(function () {
      URL.revokeObjectURL(url);
    }, 1000);
  }

  function formatDateShort(iso) {
    var parts = iso.split('-');
    if (parts.length !== 3) return iso;
    return parts[2] + ' ' + ['ene', 'feb', 'mar', 'abr', 'may', 'jun', 'jul', 'ago', 'sep', 'oct', 'nov', 'dic'][Number(parts[1]) - 1] + ' ' + parts[0];
  }

  window.StudyModal = {
    open: openModal,
    close: closeModal
  };

  window.StudyUI = {
    syncNavLinks: syncNavLinks,
    checkOverflow: checkOverflow,
    showToast: showToast,
    downloadCSV: downloadCSV,
    formatDateShort: formatDateShort
  };

  function init() {
    syncNavLinks();
    bindModals();
    checkOverflow();

    var vp = document.querySelector('#viewport');
    var sc = document.querySelector('#scale');
    var resetBtn = document.querySelector('#reset');

    if (vp) {
      vp.addEventListener('change', function () {
        syncNavLinks();
        requestAnimationFrame(checkOverflow);
      });
    }
    if (sc) {
      sc.addEventListener('change', function () {
        syncNavLinks();
        requestAnimationFrame(checkOverflow);
      });
    }
    if (resetBtn) {
      resetBtn.addEventListener('click', function () {
        syncNavLinks();
        requestAnimationFrame(checkOverflow);
      });
    }
    window.addEventListener('resize', function () {
      requestAnimationFrame(checkOverflow);
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
