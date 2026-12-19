//! The simulated network: per-connection FIFO links with latency and jitter,
//! remote peers serving their request queues, and the engine side of each
//! connection (outbox, Reject, choke).

use super::*;

impl<D: Driver> Sim<'_, D> {
    pub(super) fn one_way(&mut self, i: usize) -> Tick {
        let p = &mut self.peers[i];
        p.spec.rtt / 2 + p.spec.jitter.sample(&mut p.rng)
    }

    pub(super) fn send_up(&mut self, i: usize, msg: Up) {
        let ow = self.one_way(i);
        let p = &mut self.peers[i];
        let at = (self.now + ow).max(p.up_last);
        p.up_last = at;
        let conn = p.conn;
        self.push(at, SimEv::Up { peer: i, conn, msg });
    }

    pub(super) fn send_down(&mut self, i: usize, msg: Down) {
        let p = &mut self.peers[i];
        if p.r_serving.is_some() && !matches!(msg, Down::Block { .. }) {
            p.r_after_block.push(msg);
            return;
        }
        self.send_down_now(i, msg);
    }

    pub(super) fn send_down_now(&mut self, i: usize, msg: Down) {
        let ow = self.one_way(i);
        let p = &mut self.peers[i];
        let at = (self.now + ow).max(p.down_last);
        p.down_last = at;
        let conn = p.conn;
        self.push(
            at,
            SimEv::Down {
                peer: i,
                conn,
                msg,
                linked: false,
            },
        );
    }

    pub(super) fn join(&mut self, i: usize) {
        if self.peers[i].connected {
            return;
        }
        let n = self.geom.num_pieces() as usize;
        let now = self.now;
        self.rep.peers[i].last_join = Some(now);
        let p = &mut self.peers[i];
        p.connected = true;
        p.joined_at = now;
        p.conn += 1;
        p.r_choking = true;
        p.r_forced = false;
        p.r_interested = false;
        p.r_queue.clear();
        p.r_serving = None;
        p.r_after_block.clear();
        p.up_last = now;
        p.down_last = now;
        p.link_hold = now;
        p.l_has = p.r_has.clone();
        p.l_choked = true;
        p.l_outbox.clear();
        p.l_flush_armed = false;
        p.l_wire.clear();
        let (slot, fast, reqq) = (p.slot, p.spec.fast, p.spec.reqq);
        let have_all = fast && p.r_has.all();
        let has = if have_all {
            BitSet::new(n)
        } else {
            p.r_has.clone()
        };
        self.rep.peers[i].joins += 1;
        self.deliver(Event::PeerJoined {
            peer: slot,
            has,
            fast,
            reqq,
            origin: std::net::SocketAddr::from(([10, 0, (i >> 8) as u8, i as u8], 6881)),
        });
        if have_all && self.peers[i].connected {
            self.deliver(Event::HaveAll { peer: slot });
        }
    }

    /// Close the connection (both sides forget everything in flight).
    pub(super) fn drop_peer(&mut self, i: usize) {
        let p = &mut self.peers[i];
        if p.connected {
            self.rep.peers[i].connected_time += self.now - p.joined_at;
        }
        p.connected = false;
        p.r_queue.clear();
        p.r_serving = None;
        p.r_after_block.clear();
        p.l_outbox.clear();
        p.l_wire.clear();
        p.l_flush_armed = false;
    }

    pub(super) fn flush(&mut self, i: usize) {
        self.peers[i].l_flush_armed = false;
        if !self.peers[i].connected {
            return;
        }
        let items = std::mem::take(&mut self.peers[i].l_outbox);
        let last = items.last().map(|(k, _)| *k);
        for (key, generation) in items {
            let peer = &mut self.peers[i];
            peer.l_wire.entry(key).or_default().push_back(Wire {
                generation,
                cancelled: false,
            });
            self.send_up(i, Up::Request(key));
        }
        // One write carries the whole batch; `Sent` for the last one covers the rest.
        if let Some(key) = last {
            let peer = self.peers[i].slot;
            self.deliver(Event::Sent { peer, key });
        }
    }

    pub(super) fn refuse(&mut self, i: usize, key: BlockKey) {
        self.rep.peers[i].refused += 1;
        if self.peers[i].spec.fast {
            self.rep.peers[i].rejects_sent += 1;
            self.send_down(i, Down::Reject(key));
        }
    }

    /// A message from us reached the remote peer.
    pub(super) fn remote_recv(&mut self, i: usize, msg: Up) {
        match msg {
            Up::Request(key) => {
                self.rep.peers[i].requests_received += 1;
                let p = &self.peers[i];
                if p.r_choking || !p.r_has.get(key.piece.usize()) {
                    self.refuse(i, key);
                } else if p.r_queue.len() + p.r_serving.is_some() as usize
                    >= p.spec.queue_limit as usize
                {
                    self.rep.peers[i].queue_overflow += 1;
                    self.refuse(i, key);
                } else {
                    self.peers[i].r_queue.push_back(key);
                    self.try_serve(i);
                }
            }
            Up::Cancel(key) => {
                self.rep.peers[i].cancels_received += 1;
                let sb = self.scn.net.send_buffer;
                let block = self.geom.block_size(key) as u64;
                let p = &mut self.peers[i];
                if p.spec.ignores_cancel {
                    return;
                }
                // Requests already in the send buffer go out whatever we say.
                let committed = if sb == 0 {
                    0
                } else {
                    let bytes = (p.r_rate as u128 * sb as u128 / ticks::secs(1) as u128) as u64;
                    bytes.div_ceil(block.max(1)) as usize
                };
                if let Some(at) = p.r_queue.iter().position(|k| *k == key)
                    && at >= committed
                {
                    p.r_queue.remove(at);
                    self.rep.peers[i].cancels_honored += 1;
                    if self.peers[i].spec.fast {
                        self.rep.peers[i].rejects_sent += 1;
                        self.send_down(i, Down::Reject(key));
                    }
                }
            }
            Up::Interest(on) => {
                let p = &mut self.peers[i];
                p.r_interested = on;
                if on && p.r_choking && !p.r_forced && p.spec.choke.unchoke_on_interest {
                    let (at, conn) = (self.now + p.spec.choke.unchoke_delay, p.conn);
                    self.push(
                        at,
                        SimEv::RemoteChoke {
                            peer: i,
                            conn,
                            choke: false,
                            flap: false,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn remote_choke(&mut self, i: usize, choke: bool, flap: bool) {
        let p = &mut self.peers[i];
        let conn = p.conn;
        if choke {
            if p.r_choking {
                return;
            }
            p.r_choking = true;
            let dropped: Vec<BlockKey> = p.r_queue.drain(..).collect();
            let fast = p.spec.fast;
            let next = p.spec.choke.flap.map(|f| {
                Jitter::Exp {
                    mean: f.mean_choked,
                    cap: f.mean_choked * 20,
                }
                .sample(&mut p.rng)
            });
            self.send_down(i, Down::Choke(true));
            self.rep.peers[i].refused += dropped.len() as u64;
            if fast {
                for k in dropped {
                    self.rep.peers[i].rejects_sent += 1;
                    self.send_down(i, Down::Reject(k));
                }
            }
            if let Some(d) = next {
                self.push(
                    self.now + d.max(1),
                    SimEv::RemoteChoke {
                        peer: i,
                        conn,
                        choke: false,
                        flap: true,
                    },
                );
            }
        } else {
            if !p.r_choking || (flap && !p.r_interested) {
                return;
            }
            p.r_choking = false;
            let next = p.spec.choke.flap.map(|f| {
                Jitter::Exp {
                    mean: f.mean_unchoked,
                    cap: f.mean_unchoked * 20,
                }
                .sample(&mut p.rng)
            });
            self.send_down(i, Down::Choke(false));
            self.try_serve(i);
            if let Some(d) = next {
                self.push(
                    self.now + d.max(1),
                    SimEv::RemoteChoke {
                        peer: i,
                        conn,
                        choke: true,
                        flap: true,
                    },
                );
            }
        }
    }

    pub(super) fn try_serve(&mut self, i: usize) {
        let p = &mut self.peers[i];
        if p.r_serving.is_some() || p.r_choking || p.r_rate == 0 {
            return;
        }
        let Some(key) = p.r_queue.pop_front() else {
            return;
        };
        p.r_serving = Some(key);
        let mut dur = hash::duration(self.geom.block_size(key) as u64, p.r_rate);
        // Our downlink's queue holds at most `NetConfig::link_queue` of data:
        // beyond it the senders slow down (TCP), each by the same delay, so
        // the link is shared.
        if self.scn.net.downlink.is_some() {
            let limit = self.now + self.scn.net.link_queue;
            dur = dur.max(self.link_free.saturating_sub(limit));
        }
        let conn = p.conn;
        self.push(self.now + dur, SimEv::ServeDone { peer: i, conn });
    }

    pub(super) fn serve_done(&mut self, i: usize) {
        let p = &mut self.peers[i];
        let Some(key) = p.r_serving.take() else {
            return;
        };
        let c = p.spec.corrupt;
        let corrupt = c >= 1.0 || (c > 0.0 && p.rng.random::<f64>() < c);
        let after = std::mem::take(&mut p.r_after_block);
        let size = self.geom.block_size(key) as u64;
        self.rep.peers[i].blocks_sent += 1;
        self.rep.peers[i].bytes_sent += size;
        self.send_down_now(i, Down::Block { key, corrupt });
        for m in after {
            self.send_down_now(i, m);
        }
        self.try_serve(i);
    }

    /// A block for `key` arrived: the request it answers, matched as the engine does
    /// (`Inflight::take_for_piece`). The oldest live request comes first, whatever
    /// its generation: a peer without Fast that honored our Cancel says nothing, so
    /// the cancelled request before it may never be answered.
    fn take_wire(&mut self, i: usize, key: BlockKey) -> Option<Wire> {
        let p = &mut self.peers[i];
        let q = p.l_wire.get_mut(&key)?;
        let w = match q.iter().position(|w| !w.cancelled) {
            Some(at) => {
                let w = q.remove(at);
                if !p.spec.fast {
                    q.drain(..at);
                }
                w
            }
            None => q.pop_front(),
        };
        if q.is_empty() {
            p.l_wire.remove(&key);
        }
        w
    }

    /// The peer rejected the oldest request for `key`.
    fn pop_wire(&mut self, i: usize, key: BlockKey) -> Option<Wire> {
        let wire = &mut self.peers[i].l_wire;
        let q = wire.get_mut(&key)?;
        let w = q.pop_front();
        if q.is_empty() {
            wire.remove(&key);
        }
        w
    }

    /// A message from the remote peer reached the engine.
    pub(super) fn local_recv(&mut self, i: usize, msg: Down) {
        let slot = self.peers[i].slot;
        match msg {
            Down::Block { key, corrupt } => {
                let size = self.geom.block_size(key) as u64;
                let Some(w) = self.take_wire(i, key) else {
                    self.rep.bytes.unsolicited += size;
                    return;
                };
                self.rep.bytes.downloaded += size;
                if w.cancelled {
                    self.rep.bytes.cancelled_arrived += size;
                }
                let claim = self.store.claim(key, w.generation, slot, corrupt);
                match claim {
                    Claim::Committed => self.rep.bytes.committed += size,
                    Claim::Dup => self.rep.bytes.dup += size,
                    Claim::Stale => self.rep.bytes.stale += size,
                }
                self.deliver(Event::BlockDone {
                    peer: slot,
                    key,
                    generation: w.generation,
                    dup: claim != Claim::Committed,
                });
            }
            Down::Reject(key) => {
                let Some(w) = self.pop_wire(i, key) else {
                    return;
                };
                // A Reject answering our Cancel is only an acknowledgement.
                if !w.cancelled {
                    self.deliver(Event::Rejected {
                        peer: slot,
                        key,
                        refused: true,
                    });
                }
            }
            Down::Choke(true) => {
                self.peers[i].l_choked = true;
                self.deliver(Event::Choked(slot));
                if !self.peers[i].connected {
                    return;
                }
                // Unsent requests are dropped: the engine never writes them to a peer
                // that chokes us. Non-fast peers silently discard everything queued
                // (BEP 3); every block still on its way arrived before the Choke.
                let mut dropped: Vec<BlockKey> =
                    self.peers[i].l_outbox.drain(..).map(|(k, _)| k).collect();
                if !self.peers[i].spec.fast {
                    let wire = std::mem::take(&mut self.peers[i].l_wire);
                    for (k, q) in wire {
                        dropped.extend(q.iter().filter(|w| !w.cancelled).map(|_| k));
                    }
                }
                for key in dropped {
                    self.deliver(Event::Rejected {
                        peer: slot,
                        key,
                        refused: false,
                    });
                }
            }
            Down::Choke(false) => {
                self.peers[i].l_choked = false;
                self.deliver(Event::Unchoked(slot));
            }
            Down::Have(piece) => {
                self.peers[i].l_has.set(piece as usize, true);
                self.deliver(Event::Have {
                    peer: slot,
                    piece: PieceIdx(piece),
                });
            }
        }
    }
}
