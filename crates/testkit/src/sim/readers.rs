//! Players and their streams: open, close and fail readers, sample seeks, and
//! step playback through published bytes.

use super::*;

impl<D: Driver> Sim<'_, D> {
    /// Open a stream of player `pi` at `pos` that reads `len` bytes (to the end
    /// of the file if `None`), then closes.
    pub(super) fn open_reader(
        &mut self,
        pi: usize,
        file: u32,
        pos: u64,
        len: Option<u64>,
        initial: bool,
    ) {
        let Some(span) = self.geom.file_span(FileIdx(file)) else {
            return;
        };
        if span.is_empty() {
            return;
        }
        let pos = pos.clamp(span.start, span.end - 1);
        let end = len.map_or(span.end, |l| pos.saturating_add(l.max(1)).min(span.end));
        let rid = ReaderId(self.next_reader);
        self.next_reader += 1;
        let first = self.geom.piece_at(pos).unwrap_or(PieceIdx(0));
        let need = self.geom.pieces_for(seedpipe_types::ByteRange::new(
            pos,
            (pos + self.scn.seek_unit).min(span.end),
        ));
        let cold_pieces = need
            .clone()
            .filter(|&p| self.store.state(PieceIdx(p)) == PieceState::Absent)
            .count();
        self.rep.seeks.push(SeekSample {
            player: pi as u32,
            reader: rid,
            pos,
            opened_at: self.now,
            initial,
            cold_pieces,
            first_byte: None,
            latency: None,
            abandoned: false,
        });
        let sample = self.rep.seeks.len() - 1;
        self.sample_need.push((first, need));
        self.pending_samples.push(sample);
        let pl = &mut self.players[pi];
        pl.opened_once = true;
        pl.epoch += 1;
        pl.cur = Some(Reader {
            rid,
            start: pos,
            end,
            pos,
            played: pos,
            carry: 0,
            playing: false,
            last_tick: self.now,
            opened_at: self.now,
            waiting: None,
            waiting_since: None,
            last_poll: self.now,
            paused_sent: false,
            moved_piece: first.0,
            moved_at: self.now,
            stalled_since: None,
            sample,
        });
        let epoch = pl.epoch;
        let hints = MediaHints {
            bytes_per_sec: if pl.spec.announce_bitrate {
                pl.spec.bitrate
            } else {
                None
            },
            ..MediaHints::default()
        };
        self.rep.readers.opened += 1;
        let announced = pl.spec.announce_end && end < span.end;
        self.deliver(Event::ReaderOpen {
            id: rid,
            file: FileIdx(file),
            pos,
            end: announced.then_some(end),
            hints,
        });
        self.check_samples();
        self.push(self.now, SimEv::ReaderTick { player: pi, epoch });
    }

    pub(super) fn close_reader(&mut self, pi: usize) {
        if let Some(r) = self.players[pi].cur.take() {
            self.players[pi].epoch += 1;
            self.retire_reader(r);
        }
    }

    pub(super) fn retire_reader(&mut self, r: Reader) {
        if let Some(s) = r.stalled_since {
            self.rep.readers.stall_time += self.now - s;
        }
        if let Some(s) = r.waiting_since {
            self.rep.readers.max_wait = self.rep.readers.max_wait.max(self.now - s);
            self.rep.readers.waits.push((s, self.now - s));
        }
        if let Some(at) = self.pending_samples.iter().position(|&s| s == r.sample) {
            self.pending_samples.swap_remove(at);
            self.rep.seeks[r.sample].abandoned = true;
        }
        self.rep.readers.closed += 1;
        self.deliver(Event::ReaderClosed(r.rid));
    }

    pub(super) fn fail_reader(&mut self, rid: ReaderId, err: StreamError) {
        let found = self
            .players
            .iter()
            .position(|p| p.cur.as_ref().is_some_and(|r| r.rid == rid));
        let Some(pi) = found else {
            self.rep.fails.push(FailRecord {
                at: self.now,
                reader: rid,
                err,
                opened_at: None,
                waiting_since: None,
            });
            return;
        };
        let (opened_at, waiting_since, pos) =
            self.players[pi].cur.as_ref().map_or((None, None, 0), |r| {
                (Some(r.opened_at), r.waiting_since, r.pos)
            });
        self.rep.fails.push(FailRecord {
            at: self.now,
            reader: rid,
            err,
            opened_at,
            waiting_since,
        });
        // The HTTP body ends with an error; dropping it closes the reader.
        self.close_reader(pi);
        if let Some(d) = self.players[pi].spec.retry_after_fail {
            let len = self.players[pi].spec.range;
            self.push(
                self.now + d,
                SimEv::Reopen {
                    player: pi,
                    pos,
                    len,
                },
            );
        }
    }

    pub(super) fn check_samples(&mut self) {
        let now = self.now;
        let mut k = 0;
        while k < self.pending_samples.len() {
            let si = self.pending_samples[k];
            let (first, need) = self.sample_need[si].clone();
            let s = &mut self.rep.seeks[si];
            if s.first_byte.is_none() && self.store.is_published(first) {
                s.first_byte = Some(now - s.opened_at);
            }
            if need.clone().all(|p| self.store.is_published(PieceIdx(p))) {
                s.latency = Some(now - s.opened_at);
                self.pending_samples.swap_remove(k);
                continue;
            }
            k += 1;
        }
    }

    pub(super) fn step_reader(&mut self, pi: usize) {
        let now = self.now;
        let net = &self.scn.net;
        let (bitrate, buffer, startup) = {
            let s = &self.players[pi].spec;
            (s.bitrate, s.buffer, s.startup)
        };
        let user_paused = self.players[pi].user_paused;
        let Some(mut r) = self.players[pi].cur.take() else {
            return;
        };
        let mut events: Vec<Event> = Vec::new();

        // Playback consumes the buffer.
        let dt = now - r.last_tick;
        r.last_tick = now;
        if let Some(rate) = bitrate
            && r.playing
            && !user_paused
        {
            let total = rate as u128 * dt as u128 + r.carry;
            r.carry = total % 1_000_000;
            let target = r.played + (total / 1_000_000) as u64;
            if target > r.pos && r.pos < r.end {
                r.played = r.pos;
                if r.stalled_since.is_none() {
                    r.stalled_since = Some(now);
                    self.rep.readers.stalls += 1;
                }
            } else {
                r.played = target.min(r.end);
                if let Some(s) = r.stalled_since.take() {
                    self.rep.readers.stall_time += now - s;
                }
            }
        }

        // The player pulls bytes while its buffer has room (socket backpressure).
        let limit = match bitrate {
            Some(_) => r.played.saturating_add(buffer),
            None => u64::MAX,
        }
        .min(r.end);
        let mut advanced = false;
        while r.pos < limit {
            let Some(piece) = self.geom.piece_at(r.pos) else {
                break;
            };
            if self.store.is_published(piece) {
                let pend = self.geom.piece_range(piece).end.min(limit);
                let n = pend - r.pos;
                self.rep.bytes.read_by_players += n;
                if self.store.is_bad(piece) {
                    self.rep.bytes.wrong_served += n;
                }
                self.store.mark_read(piece);
                r.pos = pend;
                advanced = true;
                if let Some(s) = r.waiting_since.take() {
                    self.rep.readers.max_wait = self.rep.readers.max_wait.max(now - s);
                    self.rep.readers.waits.push((s, now - s));
                }
                r.waiting = None;
            } else {
                if r.waiting != Some(piece.0) {
                    r.waiting = Some(piece.0);
                    if r.waiting_since.is_none() {
                        r.waiting_since = Some(now);
                    }
                    self.rep.readers.waiting_events += 1;
                    events.push(Event::ReaderWaiting { id: r.rid, piece });
                }
                break;
            }
        }
        if let Some(s) = r.waiting_since {
            self.rep.readers.max_wait = self.rep.readers.max_wait.max(now - s);
        }
        if advanced || r.waiting.is_some() {
            r.last_poll = now;
        }
        if !r.playing && r.pos - r.start >= startup.min(r.end - r.start) {
            r.playing = true;
        }

        // Position reports: piece boundaries, rate-limited; always after a pause.
        let forced = advanced && r.paused_sent;
        if forced {
            r.paused_sent = false;
        }
        let cur_piece = self.geom.piece_at(r.pos.min(r.end - 1)).map_or(0, |p| p.0);
        if forced || (cur_piece != r.moved_piece && now - r.moved_at >= net.moved_min_interval) {
            r.moved_piece = cur_piece;
            r.moved_at = now;
            self.rep.readers.moved_events += 1;
            events.insert(
                0,
                Event::ReaderMoved {
                    id: r.rid,
                    pos: r.pos,
                },
            );
        }
        if !r.paused_sent && r.pos < r.end && now - r.last_poll >= net.pause_after {
            r.paused_sent = true;
            self.rep.readers.paused_events += 1;
            events.push(Event::ReaderPaused(r.rid));
        }
        let eof = r.pos >= r.end;
        // A ranged stream (the seek bench) is done with its sample once it has
        // read the seek unit, as the client measures it, even if pieces it
        // read early were evicted before the last one was published.
        if self.players[pi].spec.range.is_some()
            && r.pos >= (r.start + self.scn.seek_unit).min(r.end)
            && let Some(at) = self.pending_samples.iter().position(|&s| s == r.sample)
        {
            self.pending_samples.swap_remove(at);
            let s = &mut self.rep.seeks[r.sample];
            s.latency = Some(now - s.opened_at);
            s.first_byte.get_or_insert(now - s.opened_at);
        }
        self.players[pi].cur = Some(r);
        for ev in events {
            self.deliver(ev);
        }
        if eof {
            self.close_reader(pi);
            self.chain_next(pi);
        }
    }

    /// After a stream read to its end, open the next of `PlaySpec::chain`.
    fn chain_next(&mut self, pi: usize) {
        let pl = &mut self.players[pi];
        let Some(&(off, len)) = pl.spec.chain.get(pl.chain_next) else {
            return;
        };
        pl.chain_next += 1;
        let (file, gap) = (pl.file, pl.spec.chain_gap);
        let Some(span) = self.geom.file_span(FileIdx(file)) else {
            return;
        };
        self.push(
            self.now + gap,
            SimEv::Reopen {
                player: pi,
                pos: span.start + off,
                len: Some(len),
            },
        );
    }
}
