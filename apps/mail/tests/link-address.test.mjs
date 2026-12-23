import assert from 'node:assert/strict';
import test from 'node:test';
import { domainToASCII, domainToUnicode } from 'node:url';
import { readLink, readPart } from '../ui/components/link-address.mjs';

const ask = (text, href) => readLink(href, text)?.ask;

test('one press opens a link whose text names no other site', () => {
  for (const [text, href] of [
    ['shop.com', 'https://www.shop.com/'], ['www.shop.com', 'https://shop.com/'], ['shop.com', 'https://news.shop.com/today'],
    ['shop.com', 'https://shop.com/a/longer/path?x=1'], ['https://shop.com/sale', 'https://shop.com/other'], ['http://shop.com', 'https://shop.com:8443/'],
    ['Shop.COM', 'HTTPS://SHOP.com/'], ['(shop.com).', 'https://shop.com/'], ['https://shop.com/index.html?to=evil.net', 'https://shop.com/'],
    ['Your order', 'https://click.mailer.net/x'], ['', 'https://click.mailer.net/x'], ['invoice.pdf', 'https://files.shop.com/1'],
    ['24/7 support, e.g. at 3.50 a day...', 'https://click.mailer.net/x'], ['Read more\u2026', 'https://click.mailer.net/x'], ['info@shop.com', 'https://shop.com/contact'],
    ['b\u00fccher.de', 'https://xn--bcher-kva.de/'],
  ]) assert.equal(ask(text, href), '', `${text} -> ${href}`);
});

test('Mail asks when the text names another site', () => {
  for (const [text, href] of [
    ['shop.com', 'https://click.mailer.net/x'], ['Visit shop.com today', 'https://click.mailer.net/x'], ['https://shop.com/sale', 'https://click.mailer.net/x'],
    ['shop.com', 'https://shop.com.evil.net/'], ['shop.com', 'https://evilshop.com/'], ['shop.com-login', 'https://evil.net/'], ['shop.com and evil.net', 'https://evil.net/'],
    ['shop.com@evil.net', 'https://evil.net/'], ['https://shop.com@evil.net/', 'https://evil.net/'], ['info@shop.com', 'https://evil.net/'],
    ['shop .com', 'https://evil.net/'], ['shop\u3002com', 'https://evil.net/'], ['shop\uff0ecom', 'https://evil.net/'], ['sh\u200bop.c\u00adom', 'https://evil.net/'], ['\u202eshop.com', 'https://evil.net/'],
    ['shop.anything', 'https://evil.net/'], ['www.shop.pdf', 'https://evil.net/'], ['news.shop.com', 'https://shop.com/'], ['http://intranet', 'https://evil.net/'],
    ['192.0.2.7', 'https://evil.net/'], ['b\u00fccher.de', 'https://evil.net/'],
  ]) assert.equal(ask(text, href), 'text', `${text} -> ${href}`);
});

test('Mail asks when the address is an IP number, has no dot, or hides behind a name', () => {
  for (const href of ['http://192.0.2.7/', 'http://3221225991/', 'http://0xc0000207/', 'http://0300.0.2.7/', 'http://[2001:db8::1]/', 'http://[::ffff:192.0.2.7]/', 'http://localhost:8080/', 'http://intranet/']) {
    assert.equal(ask('Your order', href), 'address', href);
  }
  assert.deepEqual(readLink('https://shop.com:secret@evil.net/x', 'shop.com'), { href: 'https://evil.net/x', shown: 'https://evil.net/x', host: 'evil.net', text: 'shop.com', ask: 'name' }, 'it opens without the name');
  assert.equal(ask('Your order', 'https://shop.com@evil.net/'), 'name');
});

test('honest names in every alphabet open, look-alikes are asked about', () => {
  const honest = ['b\u00fccher.de', 'm\u00fcller.de', 'caf\u00e9.fr', 'stra\u00dfe.de', '\u03b5\u03bb\u03bb\u03ac\u03b4\u03b1.gr', '\u65e5\u672c\u8a9e.jp', '\u6771\u4eac\u30bf\u30ef\u30fcnews.jp',
    '\u0440\u043e\u0441\u0441\u0438\u044f.\u0440\u0444', '\u0441\u0430\u0445\u0430\u0440.\u0440\u0444', '\u043c\u043e\u0441\u043a\u0432\u0430.com', '\ud55c\uad6d\uc5b4.kr', '\u05e2\u05d1\u05e8\u05d9\u05ea.co.il', '\u0645\u0635\u0631.example', 'shop.\u4e2d\u56fd', 'xn--bcher-kva.de'];
  const disguised = ['\u0440\u0430ypal.com', 'payp\u0430l.com', 'www.payp\u0430l.com', '\u0430\u0440\u0440\u04cf\u0435.com', '\u03c1\u03b1y.com', '\u043e\u03bf.com', 'g\u043e\u043egle.com.evil.net', '\u4e05witter.com', '\u0441\u043e\u0440.com'];
  for (const name of honest) for (const spelled of [name, domainToASCII(name)]) assert.equal(ask('Your order', `https://${spelled}/`), '', `${name} as ${spelled}`);
  for (const name of disguised) for (const spelled of [name, domainToASCII(name)]) assert.equal(ask('Your order', `https://${spelled}/`), 'letters', `${name} as ${spelled}`);
});

test('an honest name is shown in its own letters, a name that may deceive as the browser writes it', () => {
  for (const name of ['b\u00fccher.de', 'www.m\u00fcller.de', 'stra\u00dfe.de', 'sm\u00f8rrebr\u00f8d.dk', '\u0142\u00f3d\u017a.pl', '\u03b5\u03bb\u03bb\u03ac\u03b4\u03b1.gr', '\u65e5\u672c\u8a9e.jp', '\u0440\u043e\u0441\u0441\u0438\u044f.\u0440\u0444']) {
    const link = readLink(`https://${domainToASCII(name)}:8443/xn--path?to=${domainToASCII(name)}`);
    assert.deepEqual([link.host, link.text, link.shown], [name, name, `https://${name}:8443/xn--path?to=${domainToASCII(name)}`]);
    assert.equal(link.href, `https://${domainToASCII(name)}:8443/xn--path?to=${domainToASCII(name)}`, 'what opens stays the exact address');
  }
  for (const name of ['p\u0251ypal.com', 'k\u0131ng.com', '\u0440\u0430ypal.com', '\u0430\u0440\u0440\u04cf\u0435.com']) {
    const link = readLink(`https://${name}/`);
    assert.deepEqual([link.host, link.shown], [domainToASCII(name), `https://${domainToASCII(name)}/`]);
  }
});

test('every name reads as the browser writes it', () => {
  const letters = ['\u00e4', '\u00df', '\u00e9', 'z', 'a', '7', '\u0436', '\u03bb', '\u65e5', '\u{20bb7}', '\u05d0', '-'];
  let seed = 7, read = 0;
  for (let round = 0; round < 3000; round += 1) {
    let name = '';
    for (let i = 0; i < 1 + (round % 14); i += 1) { seed = (seed * 48271) % 2147483647; name += letters[seed % letters.length]; }
    const written = domainToASCII(`${name}.example`);
    if (!written.startsWith('xn--')) continue;
    const part = written.slice(0, -'.example'.length);
    assert.equal(readPart(part), domainToUnicode(written).slice(0, -'.example'.length), part);
    read += 1;
  }
  assert.ok(read > 1000, `${read}`);
  for (const broken of ['xn--', 'xn--a', 'xn--99999999999', 'xn--bcher-kv']) assert.equal(readPart(broken), null, broken);
});
