import test from 'node:test';
import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {broadcast,watchClient} from '../events.mjs';
test('closed SSE responses are removed before another write',()=>{const c={writableEnded:true,write(){throw Error('must not write')}};const clients=new Set([c]);broadcast(clients,'data');assert.equal(clients.size,0);});
test('backpressure skips snapshots instead of ending the event stream',()=>{let writes=0,ended=false;const c={writableNeedDrain:true,write(){writes++;return false},end(){ended=true}};const clients=new Set([c]);broadcast(clients,'first');assert.equal(writes,0);c.writableNeedDrain=false;broadcast(clients,'second');assert.equal(writes,1);assert.equal(ended,false);assert.equal(clients.size,1);});
test('response errors remove and destroy the client without an unhandled event',()=>{const c=new EventEmitter();let destroyed=false;c.destroy=()=>{destroyed=true};const clients=new Set([c]);watchClient(clients,c);c.emit('error',Error('write after end'));assert.equal(clients.size,0);assert.ok(destroyed);});
