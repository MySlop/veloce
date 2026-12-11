#[test]
#[ignore = "scheduler benchmark; run alone in release mode with --nocapture"]
fn benchmark_submit_capacity_with_real_commands() {
    use std::hint::black_box;
    use std::time::Instant;
    for (batch, rounds) in [(1usize, 2000usize), (64, 2000), (4095, 300)] {
        let scheduler = Scheduler {
            lanes: Mutex::new(test_lanes(32 << 20)),
            work: Condvar::new(),
            finished: Condvar::new(),
            destinations: Arc::new(Mutex::new(destinations::Destinations::default())),
            workers_started: AtomicUsize::new(1),
        };
        let lane = Lane::new(0, 4160);
        let shared = Arc::clone(&lane.unsubmitted);
        scheduler.lock().lanes.insert(1, lane);
        let mut submit_ns = Vec::with_capacity(rounds);
        let mut held_ns = Vec::with_capacity(rounds);
        for round in 0..rounds + 10 {
            for n in 0..batch {
                let mut request = test_req(64 << 10, 0);
                request.tag = black_box((round * batch + n) as u64);
                let _ = try_enqueue(&shared, Command::Read(QueuedRequest::new(request), None));
            }
            let taken = take_commands(&shared);
            let mut lanes = scheduler.lock();
            let held = Instant::now();
            let begin = Instant::now();
            lanes.submit(1, taken, false);
            let submit = begin.elapsed().as_nanos();
            let lane = &lanes.lanes[&1];
            assert_eq!(lane.reads.len(), batch);
            let duration = held.elapsed().as_nanos();
            drop(lanes);
            scheduler.lock().lanes.get_mut(&1).unwrap().reads.clear();
            shared.in_flight.store(0, Ordering::Relaxed);
            if round >= 10 {
                submit_ns.push(submit);
                held_ns.push(duration);
            }
        }
        submit_ns.sort_unstable();
        held_ns.sort_unstable();
        println!("submit_capacity batch={batch} rounds={rounds} command_bytes={} submit_p50_ns={} submit_p99_ns={} mutex_hold_p50_ns={} mutex_hold_p99_ns={}",
            size_of::<Command>(), submit_ns[rounds / 2], submit_ns[rounds * 99 / 100], held_ns[rounds / 2], held_ns[rounds * 99 / 100]);
    }
}
