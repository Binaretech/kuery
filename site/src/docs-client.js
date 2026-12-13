const sidebar = document.querySelector('.doc-sidebar details');
const compact = matchMedia('(max-width: 900px)');
function sizeMenu() {
  sidebar.open = !compact.matches;
  if (!compact.matches) {
    const active = sidebar.querySelector('[aria-current]');
    if (active.getBoundingClientRect().bottom > innerHeight) {
      sidebar.parentElement.scrollTop = active.offsetTop - 120;
    }
  }
}
sizeMenu();
compact.addEventListener('change', sizeMenu);

const links = [...document.querySelectorAll('.doc-outline a')];
if (links.length) {
  const sections = links.map((link) => document.getElementById(link.hash.slice(1)));
  const update = () => {
    const current = sections.findLastIndex((el) => el.getBoundingClientRect().top <= 160);
    links.forEach((link, i) => {
      if (i === Math.max(0, current)) link.setAttribute('aria-current', 'location');
      else link.removeAttribute('aria-current');
    });
  };
  addEventListener('scroll', update, { passive: true });
  update();
}

for (const pre of document.querySelectorAll('.prose pre')) {
  const wrapper = document.createElement('div');
  wrapper.className = 'code-block';
  const bar = document.createElement('div');
  bar.textContent = pre.dataset.language || 'text';
  pre.before(wrapper);
  wrapper.append(bar, pre);
  if (!navigator.clipboard) continue;
  const copy = document.createElement('button');
  copy.type = 'button';
  copy.textContent = 'Copy';
  copy.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(pre.textContent);
      copy.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(pre);
      copy.textContent = 'Selected';
    }
    setTimeout(() => {
      copy.textContent = 'Copy';
    }, 2000);
  });
  bar.append(copy);
}

const openSearch = document.querySelector('#find-docs');
const dialog = document.querySelector('#search-docs');
const input = dialog.querySelector('input');
const status = dialog.querySelector('[role="status"]');
const matches = dialog.querySelector('.matches');
let index;

function search() {
  if (!index) return;
  const query = input.value.trim().toLowerCase();
  const results = index
    .filter((entry) => entry.title.toLowerCase().includes(query) || entry.text.toLowerCase().includes(query))
    .sort(
      (a, b) => Number(b.title.toLowerCase().includes(query)) - Number(a.title.toLowerCase().includes(query)),
    );
  status.textContent = !query
    ? 'Browse topics'
    : results.length
      ? `${results.length} matching topics`
      : 'No matches. Try another term.';
  matches.replaceChildren();
  for (const { title, url, text, group } of results) {
    const link = document.createElement('a');
    link.href = url;
    link.textContent = title;
    const info = document.createElement('span');
    const start = Math.max(0, text.toLowerCase().indexOf(query) - 42);
    info.textContent = query ? (start ? '…' : '') + text.slice(start, start + 110) + '…' : group;
    link.append(info);
    matches.append(link);
  }
  matches.scrollTop = 0;
}

openSearch.hidden = false;
openSearch.addEventListener('click', async () => {
  dialog.showModal();
  input.select();
  if (index) return;
  status.textContent = 'Loading topics…';
  try {
    const response = await fetch(import.meta.env.BASE_URL + 'docs/search.json');
    if (!response.ok) throw new Error();
    index = await response.json();
    search();
  } catch {
    status.textContent = 'Search unavailable. Browse topics in the menu.';
  }
});
input.addEventListener('input', search);
dialog.addEventListener('click', (event) => {
  if (event.target === dialog) dialog.close();
});
dialog.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') {
    event.preventDefault();
    dialog.close();
  }
  if (event.target === input && event.key === 'Enter') {
    event.preventDefault();
    matches.firstElementChild?.click();
  }
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault();
    const active = document.activeElement;
    if (active === input) matches.firstElementChild?.focus();
    else if (event.key === 'ArrowDown') active.nextElementSibling?.focus();
    else (active.previousElementSibling || input).focus();
  }
});
document.addEventListener('keydown', (event) => {
  if (dialog.open || event.altKey) return;
  if (event.key === '/' || ((event.metaKey || event.ctrlKey) && event.key === 'k')) {
    event.preventDefault();
    openSearch.click();
  }
});
