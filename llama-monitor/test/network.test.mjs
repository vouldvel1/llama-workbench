import test from 'node:test';
import assert from 'node:assert/strict';
import {allowedHost,networkURLs} from '../network.mjs';
const interfaces={lo:[{address:'127.0.0.1',family:'IPv4',internal:true}],wifi:[{address:'192.168.10.90',family:'IPv4',internal:false},{address:'::1',family:'IPv6',internal:true}]};
test('LAN and loopback hosts are accepted while unrelated hostnames are rejected',()=>{assert.ok(allowedHost('192.168.10.90',interfaces));assert.ok(allowedHost('localhost',interfaces));assert.ok(allowedHost('[::1]',interfaces));assert.ok(!allowedHost('unrelated.example',interfaces));assert.ok(!allowedHost('192.168.10.91',interfaces));});
test('network URLs advertise real IPv4 addresses rather than the wildcard binding',()=>{assert.deepEqual(networkURLs(8090,interfaces),['http://192.168.10.90:8090']);});
