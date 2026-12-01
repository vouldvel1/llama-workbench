export function broadcast(clients, data) {
 for (const client of clients) {
  if (client.destroyed || client.writableEnded) { clients.delete(client); continue; }
  // Every frame is a complete snapshot. Skip intermediate frames for a slow client.
  if (client.writableNeedDrain) continue;
  try { client.write(data); } catch { clients.delete(client); client.destroy(); }
 }
}
export function watchClient(clients, client) {
 const remove=()=>clients.delete(client);
 client.on('close',remove);client.on('error',()=>{remove();client.destroy();});
}
