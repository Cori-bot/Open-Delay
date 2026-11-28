import test from 'node:test';
import assert from 'node:assert/strict';
import { ACTIONS, keySvg, labelFor, dataUrl } from '../src/keys.mjs';
import { createPlugin } from '../src/controller.mjs';

test('every action has a key face with its localized label', () => {
  assert.equal(ACTIONS.length, 6);
  for (const action of ACTIONS) {
    assert.match(keySvg(action, { language: 'fr' }), new RegExp(`>${labelFor(action, 'fr')}<`));
    assert.match(keySvg(action, { active: true }), /#eeeeeb/);
  }
  assert.equal(labelFor('dev.opendelay.dump', 'fr_FR'), 'Couper');
  assert.equal(labelFor('dev.opendelay.dump', 'de'), 'Cut');
});

test('a key that appears gets its localized faces for both states', () => {
  const sent = [];
  const plugin = createPlugin({ client: { epoch: 0 }, send: value => sent.push(value), language: 'fr', log: { error() {}, warn() {} } });
  plugin.handleMessage(JSON.stringify({ event: 'willAppear', action: 'dev.opendelay.panic', context: 'k', payload: { settings: {} } }));
  const images = sent.filter(message => message.event === 'setImage');
  assert.deepEqual(images.map(message => message.payload.state), [0, 1]);
  assert.equal(images[1].payload.image, dataUrl(keySvg('dev.opendelay.panic', { active: true, language: 'fr' })));
});
