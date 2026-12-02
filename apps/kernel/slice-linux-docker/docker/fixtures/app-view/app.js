const root = document.getElementById('app');
const heading = document.createElement('h1');
heading.textContent = 'Todo';
const input = document.createElement('input');
input.id = 'title';
input.type = 'text';
input.placeholder = 'Add item';
root.append(heading, input);
