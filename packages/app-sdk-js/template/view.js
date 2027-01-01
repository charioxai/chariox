// The host supplies #app and the private bridge to the handlers in app.ts.
const root = document.getElementById('app');
const input = document.createElement('input');
input.setAttribute('aria-label', 'New item');
const add = document.createElement('button');
add.type = 'button';
add.textContent = 'Add';
const list = document.createElement('ul');
const status = document.createElement('p');
status.setAttribute('role', 'status');
root.append(input, add, status, list);

async function update(method, payload) {
  add.disabled = true;
  input.disabled = true;
  try {
    const items = await window.chariox.call(method, payload);
    list.replaceChildren(...items.map(item => {
      const row = document.createElement('li');
      row.textContent = item.title;
      return row;
    }));
    if (method === 'add') input.value = '';
    status.textContent = '';
  } catch {
    status.textContent = method === 'add' ? 'Could not save this item. Try again.' : 'Could not load items. Open the App again.';
  } finally {
    add.disabled = false;
    input.disabled = false;
  }
}
add.addEventListener('click', () => {
  const title = input.value.trim();
  if (title) void update('add', { title });
});
input.addEventListener('keydown', event => {
  if (event.key === 'Enter' && !event.isComposing) add.click();
});
void update('list', {});
