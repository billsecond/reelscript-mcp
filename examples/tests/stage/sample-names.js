// @init example: runs in every page before the page's own scripts, so real names can be swapped for
// sample ones before anything is drawn.
new MutationObserver(() => {
  for (const td of document.querySelectorAll('td.owner:not([data-sample])')) {
    td.dataset.sample = '1';
    td.textContent = 'Sample person';
  }
}).observe(document, { subtree: true, childList: true });
