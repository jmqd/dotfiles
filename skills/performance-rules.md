# Performance Engineering Rules

Language-agnostic rules for finding and fixing performance problems. Each rule cites its source. Numbers are what the authors measured on their own hardware, so treat them as orders of magnitude, not promises. Thresholds such as "above 10%" are the authors' rules of thumb.

Companion to [rust-performance-rules.md](rust-performance-rules.md). Start here for method and measurement, then go there for Rust code patterns.

## How to use this file

- **Rule IDs are stable.** Cite a rule as `BENCH-4` or `DATA-2` in reviews, findings and commit messages. When you add a rule, append it to its section with the next number. Never renumber existing rules. Family names differ from those in the Rust file, so an ID identifies its file.
- **Families:**
  - `GEN`: general principles
  - `METHOD`: analysis methodology and estimation
  - `BENCH`: measurement and benchmarking
  - `TAIL`: latency distributions and tail latency
  - `OBS`: profiling and observability
  - `WORK`: algorithms and avoiding work
  - `API`: interface design
  - `DATA`: data layout and the memory hierarchy
  - `HEAP`: allocation and copying
  - `CPU`: pipeline, branches, vectorization and code layout
  - `PAR`: parallelism and synchronization
  - `AGENT`: handing the work to AI agents: prompts, checking answers, grading skills and running tools
- **Process and patterns.** `GEN`, `METHOD`, `BENCH`, `TAIL`, `OBS` and `AGENT` describe process; the other families point to concrete code patterns. `GEN`, `METHOD` and `BENCH` apply to every other rule: a finding is a candidate until a profile or benchmark shows the code matters. That includes a finding an agent produced (`AGENT-1`).
- **Prompts.** [Example prompts](#example-prompts) collects prompts to copy: the source's own wording, and versions adapted to cite these rules. If you are the agent, give what the `AGENT` rules tell a prompt to ask for, whether or not it asks.
- **Not graded.** This file is a skill in the sense of `AGENT-24`, and nothing in this repository measures its accuracy. Its Gregg sources [1–10] are public pages of the kind `AGENT-27` warns about; the references give their dates.
- **Scope:** one program on one machine. The sources do not cover distributed systems; `TAIL` covers measuring a service's latency, not designing one. The `AGENT` examples come from a production fleet; the adapted prompts bring them back to one program.

## Sources

### Primary (most rules come from these)

| Source                                                                                      | Author                                                 | Why it matters                                                                                                                                                                                                                                 |
| ------------------------------------------------------------------------------------------- | ------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| brendangregg.com methodology pages [1–10]                                                   | Brendan Gregg                                          | Tells you where to look and in what order: the USE method, thread state analysis, off-CPU analysis, flame graphs, and a list of anti-methods. Gregg wrote *Systems Performance* and invented flame graphs.                                     |
| *Performance Prompts*: slides and talk [30], and the blog post about them [31]              | Brendan Gregg                                          | How to hand this work to AI agents: what a prompt needs, the prompts Gregg uses, and why agent answers and skills need checking and grading. One engineer's view of practice at OpenAI in September 2026; he expects it to date within a year. |
| *Performance Analysis and Tuning on Modern CPUs*, 2nd ed. (free) [11] and easyperf.net [12] | Denis Bakhvalov                                        | Explains what the CPU does with your code and how to measure it: noise control, counters, top-down analysis, memory, branches, code layout, threads.                                                                                           |
| *Performance Hints* [13] and Fast Tips of the Week [14–21]                                  | Jeff Dean and Sanjay Ghemawat; Abseil performance team | Code and design habits, each linked to a real change with a measured effect. The tips add measurement and estimation practice from running a large fleet. Examples are C++; the rules transfer.                                                |

### Additional (best hits only)

| Source | Author | Focus |
|---|---|---|
| *Algorithms for Modern Hardware* [22] | Sergey Slotin | Technique, benchmark, and mechanism for branches, caches and search structures. The book is unfinished (about 75% of Part I as of March 2022). All numbers come from one AMD Zen 2 laptop. |
| "Producing Wrong Data Without Doing Anything Obviously Wrong!" [23] | Mytkowicz, Diwan, Hauswirth, Sweeney | Measurement bias from memory layout. |
| "Rigorous Benchmarking in Reasonable Time" [24] | Kalibera and Jones | Where to repeat, how often, and how to report a speedup. |
| "How NOT to Measure Latency" slides and related READMEs [25–29] | Gil Tene | Coordinated omission, percentiles, and why averages mislead for latency. |

---

## 0. General principles

1. **GEN-1** **Think about performance while you write the code.** Choose the faster of two options when it costs no readability. If you neglect performance everywhere, "you will end up with a flat profile where there are no obvious hotspots because performance is lost all over the place" [13 §The importance of thinking about performance].
2. **GEN-2** **Scale the effort to where the code runs.** For test code, care about asymptotic complexity. For application code, ask whether it is setup or a hot path. For widely used library code, apply cheap local techniques by default, because "it is hard to tell how sensitive it might become" [13 §Estimation].
3. **GEN-3** **Remove work before you speed it up.** Consider the options in this order: "Don't do it / Do it, but don't do it again / Do it less / Do it later / Do it when they're not looking / Do it concurrently / Do it cheaper" [1 §Performance Mantras].
4. **GEN-4** **Fix algorithms and data structures before machine-level tuning.** "If a piece of code has a high-level performance inefficiency, you shouldn't apply machine-specific optimizations to it" [11 §8-0].
5. **GEN-5** **Predict cost from the hardware, not from operation counts.** On modern CPUs, counting operations "isn't just slightly wrong but is off by several orders of magnitude" [22 /complexity/hardware/]. Pipelining, out-of-order execution, SIMD and caches decide the running time.
6. **GEN-6** **Treat every result as guilty until you can explain it.** "Performance measurements should be considered guilty until proven innocent" [11 §2-7]. One claimed "up to 30% speedup" came from test instability and different memory modules, and fell to "within 1%" on a single machine [11 §2-7]. Scrutinize unexpectedly good results most of all [18].
7. **GEN-7** **Confirm a cause by changing only that cause.** Counters can point at an explanation; only an intervention confirms it. Change the suspected factor, re-measure, and check the effect moves as predicted [23 §7.2].
8. **GEN-8** **Keep looking after the first bottleneck.** Systems often have several problems, and "the first one you find may be a problem but not the problem" [2 §Strategy].
9. **GEN-9** **When the profile is flat, take many small wins.** "Making twenty separate 1% improvements in some subsystem is often eminently possible and collectively mean a pretty sizable improvement" [13 §What to do when profiles are flat]. This needs stable benchmarks (§2).
10. **GEN-10** **Stop when the payoff is too small.** Tune only user actions that matter to the business, and "if insufficient gain, suspend tuning until something changes" [1 §Method R]. Timebox an issue: "it would be better to try for a week and then turn their attention elsewhere" than to spend six months without success [1].
11. **GEN-11** **Test on every platform you ship to.** Tuned parameters such as block sizes depend on cache sizes, and the best setup on one machine "is not necessarily the best on another machine" [11 §8-0][23 §5].

## 1. Methodology and estimation

1. **METHOD-1** **Start with a problem statement.** Ask why you think there is a problem, whether the system ever performed well, "What has changed recently? (Software? Hardware? Load?)", and whether the problem can be stated as latency or run time. The answers often solve the issue or narrow it [1 §Problem Statement Method].
2. **METHOD-2** **Follow a named method, not the tools you happen to know.** "Analysis without a methodology can become a fishing expedition" [1]. Avoid the anti-methods [1]:
   - *Streetlight:* looking only where your familiar tools shine. You get an incomplete view and do not know it [2 §Tools Method].
   - *Random change:* changing tunables until something looks faster.
   - *Blame someone else:* redirecting the issue to another team on a guess.
   - *Traffic light:* reading a green dashboard as health.
3. **METHOD-3** **Characterize the load before you tune the system.** Ask who causes the load, why it is called, what it is, and how it changes over time. "A performance problem may simply be due to an excessive load applied", and then the fix is to change the load [1 §Workload Characterization Method][9].
4. **METHOD-4** **Check utilization, saturation and errors for every resource (USE).** Derive the resource list from the system's structure, then find a metric for each. Gregg finds it "solves about 80% of server issues with 5% of the effort" [2]. Metrics you cannot get become known unknowns [2 §In Practice].
5. **METHOD-5** **Read USE results in this order: errors, saturation, utilization.** Errors include retried and masked failures. "Any degree of saturation can be a problem." On resources that cannot be interrupted mid-operation, such as disks, queueing shows up once utilization passes about 70% [2 §Suggested Interpretations].
6. **METHOD-6** **Apply USE to software resources.** For a mutex, utilization is the time it was held and saturation is the threads queued on it. Thread pools, file descriptors and container quotas work the same way [2 §Software Resources].
7. **METHOD-7** **Break each thread's time into states and attack the largest waiting state first.** The states are executing, runnable, paging, sleeping on I/O, waiting on locks, and idle. "Tuning these latency states often provides the greatest wins, as their state time can be reduced to zero" [10].
8. **METHOD-8** **Do not read "time in component X" as X's own work.** That time includes the component's threads waiting for CPU, memory or locks held by something else: "it may be time spent in another application or tenant entirely" [10 §Where Time Is Really Spent].
9. **METHOD-9** **Split latency into synchronous parts until you find its origin.** Measure each layer as a histogram and investigate "the lowest layer that latency is introduced". Estimate the speedup of a fix before you commit to it [1 §Time Division Method, §By-Layer Method].
10. **METHOD-10** **Bisect.** Choose a test that "can exonerate many untested components (ideally, half of those remaining)" and is quick to run [1 §Process of Elimination].
11. **METHOD-11** **Estimate before you build.** Count the expensive operations in a design and "multiply each kind of expensive operation with its rough cost, and add the results together" [13 §Estimation]. Rough costs from that page:

    | Operation | Cost (ns) |
    |---|---|
    | L1 cache reference | 0.5 |
    | Branch mispredict | 5 |
    | Uncontended mutex lock/unlock | 15 |
    | Main memory reference | 50 |
    | Read 4 KB from SSD | 20,000 |
    | Datacenter round trip | 50,000 |
    | Disk seek | 5,000,000 |

    Worked example: for quicksorting a billion 4-byte integers, mispredicts (about 75 s) dominate memory transfer (about 7.5 s) [13 §Estimation].
12. **METHOD-12** **Estimate resource cost and latency separately.** Concurrency overlaps costs, so it cuts latency without cutting total work. Thirty serial disk reads take about 450 ms; spread over many disks they use the same resources in about 15 ms [13 §Estimation].
13. **METHOD-13** **Size an opportunity with a best-case bound.** Ask: "If we drove something's cost all the way to zero, would it be a worthwhile opportunity, or are there larger ones to pursue?" Add precision only if it could change the priority order [19].
14. **METHOD-14** **Compare against a "speed of light" baseline.** Benchmark a trivial stand-in that does only the unavoidable data movement. In one example `memcpy` ran at about 35 GiB/s against about 1 GiB/s for the parser, which shows the headroom [19][17].
15. **METHOD-15** **Gather data only if it could change the decision.** Ask "can the possible range of outcomes convince me to change my mind?" A second measurement from a different vantage point is worth more than more samples from the same one [20].
16. **METHOD-16** **Fix the analysis before you look at the data.** Write down the primary metric, the observation window and the bar for success first. "Choose and publish a methodology before looking at the data" [18].
17. **METHOD-17** **Start low-level CPU tuning with top-down analysis, after the high-level problems are fixed.** It sorts pipeline slots into Frontend Bound, Backend Bound, Bad Speculation and Retiring, which tells you which of §7–§9 applies. Using it "on code that has major performance flaws is not recommended because it will likely steer you in the wrong direction" [11 §6-5]. Bakhvalov's thresholds: act on Bad Speculation above 10% and Frontend Bound above 20% [11 §10-0, §11-1].
18. **METHOD-18** **With a flat profile, look up the stack.** "Take a step back and look for structural changes higher up in the call stacks instead of concentrating on micro-optimizations." Look for overly general code and replace it with a specialized version [13 §What to do when profiles are flat].
19. **METHOD-19** **Drill down, and ask why of each answer.** Start at the highest level, examine the next level of detail, pick the most interesting breakdown, and repeat until the problem is solved [1 §Drill-Down Analysis Method]. The 5 Whys method starts from the delivered performance, asks why, answers, and asks why of that answer, five times in all [1 §5 Whys Performance Method]. Both are short enough to hand to an agent as they stand (`AGENT-6`).
20. **METHOD-20** **Check the configuration at rest.** Static performance tuning examines a system with no load applied: software versions, hardware, firmware settings and how each component is configured; Gregg says it matters more than it sounds [30 talk]. His prompt has a CPU report its own age: "tell me how close to the latest offerings for this CPU vendor you are, in terms of years/months, and expected performance differences" [30 slide 31]. The same review covers hardware you may not know you have: of the accelerators in a modern server he asks whether they are in use, or even turned on [30 slide 13, talk].

## 2. Measurement and benchmarking

### What to measure

1. **BENCH-1** **Measure useful work per resource, not proxies.** Define a productivity metric such as requests per CPU-second. Instruction counts, IPC and the share of time in one component can move the wrong way when the application gets faster. A thread spinning on a lock "is not making forward progress, despite having high IPC" [16][14].
2. **BENCH-2** **Choose a denominator that rewards real improvements.** "If a metric tells us to do the opposite of a seemingly good thing, the metric is potentially flawed." Measuring compute per byte penalizes a change that reads fewer bytes [16].
3. **BENCH-3** **Treat benchmarks as a ladder from microbenchmark to production.** Iterate at the cheap levels and confirm at the expensive ones. "Production is ultimately what matters." If a realistic test does not confirm a microbenchmark win, find out why and fix the microbenchmark: "it is likely not measuring what is intended!" [15]
4. **BENCH-4** **Know how microbenchmarks mislead.** They keep code and data cache-resident, so lookup tables and large unrolled code look better than in production: "'Faster' implementations on microbenchmarks had larger code footprints and produced worse macrobenchmark results" [15]. They also drive one component at rates real workloads never reach [8 §6].
5. **BENCH-5** **Use realistic inputs and sweep the working-set size.** A realistic input distribution stops the branch predictor from memorizing a fixed pattern. Sweep from L1-sized to several times the last-level cache. In one example a branchy parser took about 2 ns in L1 and about 8 ns at large sizes [17][15].

### Is the benchmark valid?

6. **BENCH-6** **Analyze the system while the benchmark runs, and name its limiter.** Otherwise "you benchmark A, but actually measure B, and conclude you've measured C" [7]. Check validity first and apply statistics second: "A sound statistical method can make benchmark results seem trustworthy, when in fact, they are false" [7 §Statistical Analysis].
7. **BENCH-7** **Run the benchmark checklist on every result** [8]:
   - *Why not double?* Name what stopped it being twice as fast.
   - *Was it tuned?* Configure the target as production would.
   - *Did it break limits?* Compare the implied throughput with network, bus and device limits.
   - *Did it error?* "Errors perform differently from normal operations."
   - *Does it reproduce?* Run it ten times on an idle system.
   - *Does it matter?* Check the workload is realistic.
   - *Did it even happen?* In one case a firewall blocked everything and "the reported latency was the time it took the client to time out!"
8. **BENCH-8** **Check that a microbenchmark runs the code you intend.** Keep results alive so the compiler cannot delete the work, assert correctness, and confirm with a profile that the target is the hotspot. A result of "0 nanoseconds parsing" is a bug in the benchmark [17][11 §2-6]. Read the disassembly too, "to ensure it tests what it's supposed to" [30 slide 35].
9. **BENCH-9** **Decide whether you are measuring throughput or latency.** Timing independent iterations measures throughput, because the CPU overlaps them. To measure latency, feed each result into the next input [17][22 /data-structures/s-tree/].
10. **BENCH-10** **Never time an instrumented build.** Instrumentation in a hot path "might easily result in a 2x slowdown of the overall benchmark" [11 §5-1].
11. **BENCH-11** **Match the timer to the event.** A system clock call costs about 500 ns and suits events longer than a microsecond. A timestamp counter read costs about 5 ns [11 §2-5].

### Noise and bias

12. **BENCH-12** **For A/B comparisons, remove nondeterminism.** Disable frequency boost and SMT, use the performance governor, pin the process, and stop competing work. On one laptop the same run took 11.99 s with turbo and 13.14 s without [11 §2-1, App. A]. Keep the production configuration when you want the effect users will see [11 §2-1].
13. **BENCH-13** **Expect bias from memory and code layout.** Changing the size of an unused environment variable changed run time "frequently by about 33% and once by almost 300%", and link order can flip the sign of a result [23 §2, §4]. Removing an unrelated function cost about 10% in one case [12], and stack alignment "has been seen to produce 20% performance swings" [15]. Warm-up runs do not remove this [11 §2-1]. The effect is smaller on large inputs [24 §8.2].
14. **BENCH-14** **To beat layout bias, vary the setup and compare distributions.** Measure both versions under many link orders and environment sizes. A bigger benchmark suite does not average the bias away [23 §7.1].
15. **BENCH-15** **Find the cause of high variance before you collect more samples.** "You should figure out what is causing performance variance and how to reduce it." Do not discard samples because they are unwanted [11 §2-4].
16. **BENCH-16** **Treat few-percent differences as A/B tests.** "When you run a program on a laptop for under a second, a ±5% fluctuation in performance is completely normal" [22 /profiling/noise/].
17. **BENCH-17** **Look at short intervals and at each CPU.** A five-minute average hid CPU bursts that hit 100% for seconds at a time [2]. A system-wide average hides one saturated core [9].

### Repetition and reporting

18. **BENCH-18** **Repeat at the highest level that varies: build, process run, or in-process iteration.** One benchmark varied 3.3% between iterations and 30.3% between process runs, so iterating within one process would have hidden most of the noise [24 §3, §7.1].
19. **BENCH-19** **Measure only after the system reaches a steady, independent state.** Find the warm-up point once per benchmark and platform by inspecting the data; automated heuristics often get it wrong. If a benchmark never settles, take the same iteration from every run [24 §6].
20. **BENCH-20** **Set repetition counts from a pilot run.** Run 20–30 repetitions at each level, see which level adds the variance, and spend the time there. Add top-level repetitions until the confidence interval is narrow enough [24 §9, §11].
21. **BENCH-21** **Compare distributions, and report a speedup as an effect size with a confidence interval.** For example: "system A is faster than system B by 5.5% ± 2.5%" at 95% confidence [24 §4, §10]. "Unless distributions have low standard deviation, do not calculate speedups" [11 §2-4].
22. **BENCH-22** **Do not mistake precision for accuracy.** Many repeated runs of a simplified load test give tight error bars around the wrong number. "For many techniques, we can only measure 1 or 2 significant digits" [21].

### Regressions

23. **BENCH-23** **Fit regression detection to the noise.** Fixed thresholds suit quiet benchmarks and pre-merge checks, but a 2% threshold missed a drift of about 15% over ten days. Change-point detection catches drift and reacts later. Keep the benchmark machine's configuration fixed, because a change invalidates the history [11 §2-3].
24. **BENCH-24** **Investigate unexpected speedups as well as slowdowns.** A sudden gain often means the code skipped work [11 §2-3].

## 3. Latency and tails

1. **TAIL-1** **Do not summarize latency with a mean and standard deviation.** Latency is multi-modal. In one data set the mean was 0.06 ms and the 99.999th percentile was 38.66 ms, about 184 standard deviations away [28 slide 38][27].
2. **TAIL-2** **Record the maximum and many high percentiles, and state requirements the same way.** "If you haven't stated percentiles and a Max, you haven't specified your requirements" [27].
3. **TAIL-3** **Never average percentiles.** "You can't average percentiles. Period" [28 slides 18–19]. Keep a histogram per interval or per thread, merge the histograms, and compute percentiles from the result [26].
4. **TAIL-4** **Measure latency from when a request should have been sent** (coordinated omission). A load generator that waits for each response stops sampling exactly when the server stalls. With a single 1.4 s stall, the corrected 99th percentile was 1.27 s against 6.04 ms uncorrected [25]. Generate load at a planned rate, or use a recorder that fills in the missed samples [26].
5. **TAIL-5** **Test the measurement tool with a stall of known length.** Pause the system for a known time and check that the reported percentiles match. "Don't waste time analyzing until you establish sanity" [27][28 slides 42–44].
6. **TAIL-6** **Pick the percentile to watch from the fan-out.** If a user action makes N requests, the chance it sees at least one response beyond percentile p is 1 − p^N. With 69 requests, half of page loads see the 99th percentile. The formula assumes slow responses are not correlated in time [29][28 slides 27–28].
7. **TAIL-7** **Report throughput only with the latency behind it.** "Measuring throughput without latency behavior is [usually] meaningless." Compare systems at fixed load below saturation, where the latency target still holds [27][28].
8. **TAIL-8** **Sampling profilers average away rare stalls; trace them instead** [11 §5-5, §5-2]. See `OBS-10`.
9. **TAIL-9** **Pre-fault and lock memory before a latency-critical path.** A first touch of new memory takes a page fault that costs "just under a microsecond up to several microseconds" [11 §12-4].
10. **TAIL-10** **Keep address-space changes off the critical path in threaded programs.** Unmapping memory or changing protections interrupts every core that runs the process, and the cost grows with thread count [11 §12-4].

## 4. Profiling and observability

### Time on and off the CPU

1. **OBS-1** **Account for blocked time.** CPU profilers sample only running threads. In one example a command took 50.8 s of wall time and 12.6 s of CPU time: "We are missing 38.2 seconds!" Profile off-CPU time with stack traces to explain the gap [3]. Lock contention "can often artificially lower CPU usage" [13 §Profiling tools and tips].
2. **OBS-2** **Count blocking only on the request path.** Idle workers waiting for work dominate a raw off-CPU profile. Filter to request context before you rank stacks [3 §Request-Synchronous Context].
3. **OBS-3** **Find the waker.** A blocked stack shows where a thread waited. The reason is often in the thread that woke it [3 §Wakeups].
4. **OBS-4** **Separate scheduler delay from real blocking.** Off-CPU time includes waiting for a CPU after wakeup. Stacks with no reason to block are often involuntary context switches on saturated CPUs [3 §Caveats].
5. **OBS-5** **Do not read high CPU utilization as productive work.** A busy CPU may be stalled on memory or spinning on a lock [11 §4-2]. IPC gives a first hint: memory-bound code usually runs at 0–1 and compute-bound code at 4–6. Compare IPC only at equal clock frequency [11 §4-3].

### Reading profiles

6. **OBS-6** **Make stack walking work before you trust a profile.** Without frame pointers or symbols, partial stacks land in the wrong place and still look plausible. Frame pointers usually cost under 1% and have exposed wins "ranging from 5% to 500%" [6]. Always collect call stacks: a flat list does not show which caller makes a shared function hot [11 §5-5].
7. **OBS-7** **Read a flame graph as a population, not a timeline.** Width is how often a frame appeared in samples. A wide frame may be slow per call or just called often; sampling does not record call counts [4 §Description].
8. **OBS-8** **Look at the whole profile.** In one case the top stacks of a text report covered under 3% of samples, and the flame graph showed where the time really went [4]. Aim to understand everything above 1% [1 §CPU Profile Method].
9. **OBS-9** **Diagnose a regression with a before/after profile diff.** Normalize the sample counts first, or a change in load colors everything. View the diff in both directions so that code paths which vanished still show [5].
10. **OBS-10** **Sample to find hotspots; trace to find rare events.** Sampling is cheap but skips short stalls. Tracing records every event, and its cost scales with the event rate [11 §5-5, §5-2].
11. **OBS-11** **Sample at off-beat rates such as 99 Hz,** so samples do not line up with periodic activity [4].

### Counters and overhead

12. **OBS-12** **Turn raw counts into rates before you call something a problem.** A billion cache misses is half of two billion loads, or one in a thousand of a trillion [11 §4-9].
13. **OBS-13** **Treat multiplexed counter values as estimates.** When you request more events than the CPU has counters, the tool time-slices and scales them, which is only reliable for steady workloads [11 §5-3].
14. **OBS-14** **Use precise sampling to blame one instruction.** Ordinary samples land some distance past the culprit, and "this skid can be hundreds of processor instructions" [11 §6-7].
15. **OBS-15** **Measure the cost of the tool.** Tracing context switches cost 6–13% in one test even when summarized in the kernel. Start with a trace of a tenth of a second [3 §Overhead]. Keep production profiling below about 1% by sampling fewer machines, less often [11 §2-2]. For a command run on a production host, Gregg prefers under 0.1% [30 slide 43].
16. **OBS-16** **Know your profiler's blind spots.** A sampling profiler systematically omits some events, such as empty tables or long-lived objects [20].
17. **OBS-17** **Weigh statistics and logging on hot paths.** Each counter has a running cost; sampling stats 1 in 32 instead of 1 in 10 took one packet path from 224 ns to 85 ns [13 §Reduce stats collection costs]. A disabled log statement still costs a load and a compare, and hoisting the enabled check out of a loop gave 8–10% [13 §Avoid logging on hot code paths].

## 5. Algorithms and avoiding work

1. **WORK-1** **Look for asymptotic improvements first.** "The most critical opportunities for performance improvements come from algorithmic improvements, e.g., turning an O(N²) algorithm to O(N lg(N)) or O(N)". Check that hash functions spread keys, or hash lookups become O(N) [13 §Algorithmic improvements].
2. **WORK-2** **Add a short fast path for the common case.** Keep the inlined fast path minimal and move the rest out of line. A smaller fast path also cuts instruction-cache pressure [13 §Fast paths for common cases].
3. **WORK-3** **Compute once.** Precompute expensive properties as flags or tables, validate input once at the module boundary, and move invariant work out of loops [13 §Precompute expensive information once, §Move expensive computations outside loops].
4. **WORK-4** **Defer work until it is needed, and order work so later steps can be skipped.** Deferring one call until needed "reduces 43 seconds of CPU time to 2 seconds". Changing a search order gave a 19% throughput gain [13 §Defer expensive computation].
5. **WORK-5** **Specialize hot call sites.** A hot caller often needs a fraction of a general library. Custom printing code was "4x as fast as sprintf" [13 §Specialize code]. Cache repeated results under a cheap fingerprint of the input [13 §Use caching to avoid repeated work].
6. **WORK-6** **Use simpler structures at small sizes.** On a small array, "a linear scan is usually faster even though it has worse algorithmic complexity", because binary search mispredicts [11 §8-0]. For small dense key ranges, use an array instead of a map and a bit vector instead of a set [13 §Arrays instead of maps, §Bit vectors instead of sets].
7. **WORK-7** **Process several items per operation.** Compare many bytes with one SIMD instruction, or decode integers in groups. One grouped format decoded four integers in about a third of the time [13 §Bulk operations].
8. **WORK-8** **Lay out static search data for the cache.** A branchless binary search is 2.5–3× faster on small arrays. Storing the array in breadth-first (Eytzinger) order with prefetching is about 2× faster than the standard routine on large arrays [22 /data-structures/binary-search/]. A B-tree layout with one cache line per node, searched with SIMD, is up to 15× faster in throughput [22 /data-structures/s-tree/].

## 6. Interface design

1. **API-1** **Keep optimizations behind narrow interfaces, and do not over-promise.** Organize code so data structures can change "without affecting public interfaces". Every guarantee costs users who do not need it; pointer-stable containers allocate more because of that promise [13 §API considerations].
2. **API-2** **Offer bulk operations.** They amortize locks and boundary crossings and allow better algorithms. Building a heap in bulk takes O(N) against O(N lg N) one element at a time [13 §Bulk APIs].
3. **API-3** **Take non-owning views as parameters.** Slices and string views "reduce copying, and allow callers to pick their own container types" [13 §View types].
4. **API-4** **Let callers pass scratch space or values they already have,** such as a buffer or the current time, so the callee does not allocate or recompute [13 §Pre-allocated/pre-computed arguments].
5. **API-5** **Make general-purpose types safe for external synchronization, not internally locked.** "This way callers who do not need thread-safety don't pay for it." Put the lock inside only when nearly every use needs one [13 §Thread-compatible vs. Thread-safe types].
6. **API-6** **Do not use a wire format as an in-memory data structure.** Summing 1000 points was 20× faster with plain structs than with protobuf messages, and in-memory messages are often 5× the wire size [13 §Protocol Buffer advice].
7. **API-7** **Keep rich error types off hot routines that rarely fail.** They cost something on success too. Removing one from a hot path "eliminated a 14% CPU regression" [13 §C++-Specific advice].

## 7. Data layout and the memory hierarchy

### Layout

1. **DATA-1** **Count cache lines touched, not memory accesses.** Memory moves in whole lines. A loop that read every 16th integer of a large array ran no faster than one that read them all [22 /cpu-cache/cache-lines/]. Compact representations win by "touching fewer cache lines" [13 §Compact data structures].
2. **DATA-2** **Remove padding and oversized fields.** Order fields by alignment and use the smallest types that fit. One change to 32-bit sizes "saves ~8TiB of memory in Spanner" [13 §Memory layout][11 §8-2].
3. **DATA-3** **Group fields by how they are used.** Put fields that are read together next to each other, and move cold fields behind a pointer or into a separate array. Keep hot read-only fields away from hot mutable fields, so writes do not evict them [13 §Memory layout][11 §8-2].
4. **DATA-4** **Choose array-of-structures or structure-of-arrays by what the hot loop touches.** If it reads a few fields across many objects, split the fields into arrays, which also enables vectorization. If it uses every field of one object, keep them together, so one miss brings in the whole record [11 §8-0][22 /cpu-cache/aos-soa/].
5. **DATA-5** **Use indices instead of pointers.** A 32-bit index is half the size of a 64-bit pointer and keeps the elements contiguous [13 §Indices instead of pointers].
6. **DATA-6** **Prefer flat containers to node-per-element containers.** "By default, stay away from data structures that rely on pointers, e.g. linked lists or trees" [11 §8-2]. Replacing a tree set with a vector-backed heap took an operation from 771 ns to 281 ns [13 §Batched storage].

### Access patterns

7. **DATA-7** **Access memory sequentially, in layout order.** This uses whole cache lines and lets the hardware prefetcher run ahead. Interchange loops to match the array's layout [11 §8-2, §9-3].
8. **DATA-8** **Avoid chains of dependent loads.** Chasing pointers through a random permutation is slower than a linear scan "by multiple orders of magnitude" [22 /cpu-cache/latency/]. When random access is unavoidable, run several independent lookups at once so their misses overlap; the hardware sustains a dozen or more [22 /cpu-cache/mlp/].
9. **DATA-9** **Block loops so the working set fits in cache.** Blocking keeps data in cache until it is reused [11 §9-3]. A blocked, vectorized matrix multiply ran 50× faster than the naive loop [22 /algorithms/matmul/].
10. **DATA-10** **Avoid power-of-two strides and dimensions.** They map hot data into a few cache sets. Stride 257 ran 10× faster than stride 256 [22 /cpu-cache/associativity/]. Pad the dimension or block the loop [11 §12-2].
11. **DATA-11** **Prefetch in software only when the address is known early and the hardware cannot guess it.** Insert the prefetch well ahead of the use, then confirm that cache misses fell [11 §8-6]. "You actually fail more often than not" with software prefetching [22 /cpu-cache/prefetching/].

### Memory system limits

12. **DATA-12** **Use huge pages for random access over a large footprint.** Gains reach 30% under heavy TLB pressure, though half of one benchmark suite gained under 1%. Transparent huge pages are easier but add allocation latency [11 §8-5][22 /cpu-cache/paging/]. Before you read a result, check the memory maps for how much of the footprint huge pages back: in one test it was 4% [30 slide 37] (`AGENT-23`).
13. **DATA-13** **If memory bandwidth is the limit, move fewer bytes.** Compute tuning and extra threads stop helping; one workload saturated the bus with 3 threads. Compress or quantize the data, which cuts traffic "by 2x or 4x" [11 §8-4, §13-3].
14. **DATA-14** **Align vector data so accesses do not straddle cache lines.** A split access reads two lines. Aligning each matrix row changed performance by up to 30% [11 §12-2].
15. **DATA-15** **Use streaming stores for large write-only output.** An ordinary store to uncached memory reads the line first, which doubles bus traffic. Do not use them for data you will read again soon [22 /cpu-cache/bandwidth/].

## 8. Allocation and copying

1. **HEAP-1** **Reduce allocations, guided by an allocation profile.** Each allocation costs allocator time, and "tends to be on a new cache line", which spreads data out. One change raised throughput 21% [13 §Avoid unnecessary allocations].
2. **HEAP-2** **Pre-size containers when you know the size.** Do not reserve one element at a time, which "may lead to quadratic behavior", and do not over-reserve: preallocating 10 nodes instead of 200 cut a web server's CPU use by 7.5% [13 §Resize or reserve containers, §Defer expensive computation].
3. **HEAP-3** **Use inline storage for collections that are usually small,** so the common case allocates nothing. Avoid it when elements are large [13 §Inlined storage].
4. **HEAP-4** **Use arenas for objects that live and die together.** They cut allocation cost and pack related objects together [13 §Arenas]. Arenas in major frameworks gave "15-30% more work per CPU", far more than the destructor cost they removed [14]. Per-thread arenas avoid allocator lock contention [11 §8-3]. Do not put short-lived objects in a long-lived arena [13 §Arenas].
5. **HEAP-5** **Avoid copies.** Move instead of copying, store references into source data, and sort indices instead of large objects. Removing one copy sped up a 400 KB transfer by 10–15% [13 §Avoid copying when possible].
6. **HEAP-6** **Reuse temporaries across loop iterations.** Hoist the buffer out of the loop and clear it each time. Rebuild it now and then, because it keeps its largest-ever capacity [13 §Reuse temporary objects].

## 9. CPU: pipeline, branches, vectorization, code layout

### Dependencies and vectorization

1. **CPU-1** **Break the critical dependency chain.** A loop-carried chain runs at the instruction's latency, not its throughput. Split it into several independent accumulators and merge at the end. Splitting one recurrence in two took time per iteration from 19 ms to 10 ms [11 §9-1][22 /pipelining/throughput/].
2. **CPU-2** **Interleave long independent chains by hand.** The out-of-order window cannot reach a second chain thousands of instructions later, and the compiler will not interleave them [11 §9-1].
3. **CPU-3** **Break dependencies that pass through memory.** Repeated read-modify-write of one location, as in a histogram of similar values, serializes the loop. Alternating between partial histograms gave 10–50% [11 §12-2].
4. **CPU-4** **Check that hot loops are vectorized and that the vector path runs.** Read the compiler's report or the assembly. Common blockers are possible aliasing, floating-point reassociation, and low trip counts. Vectorization "usually yields a 5-10x speedup" [11 §9-4][22 /simd/auto-vectorization/].
5. **CPU-5** **Leave unrolling and inlining to the compiler unless a profile says otherwise.** "Always measure the performance of the changed code before forcing a compiler to inline a function" [11 §9-2, §9-3]. Hand-written low-level rewrites should follow a profile, "since compilers will often get things right on their own" [13 §Make the compiler's job easier].

### Branches

6. **CPU-6** **Replace only branches that mispredict.** A mispredict costs 10–25 cycles [11 §4-8]. A conditional select avoids it but computes both sides, so it pays "only if the branch is hard to predict" [11 §10-3]. In one test the branch won once it was predictable more than about 75% of the time [22 /pipelining/branchless/].
7. **CPU-7** **Execute fewer branches.** Replace multi-way data-dependent branches with a table lookup or arithmetic. Test many elements at once and branch once per chunk: 16 characters per test gave "5--6 times fewer branch instructions and more than 4x better performance" [11 §10-1, §10-4].
8. **CPU-8** **Replace division by a repeated runtime divisor with multiply and shift.** Division takes 10–20 cycles. Compilers already do this for constants, so keep constant divisors visible to them [22 /arithmetic/division/].

### Code layout

9. **CPU-9** **Make the hot path fall through.** Mark rare paths unlikely, move large cold blocks into separate functions, and place hot functions together [11 §11-3, §11-5, §11-6].
10. **CPU-10** **Use profile-guided optimization for front-end-bound code.** It gives up to 30% on workloads with severe front-end stalls, and post-link optimizers often add 5–10%. Train only on representative workloads [11 §11-7].
11. **CPU-11** **Treat code size as a cost, and measure hot code, not binary size.** Large code means "more icache pressure". Move error formatting out of line and collapse redundant generic instantiations [13 §Code size considerations]. "It's the amount of hot code that matters" [11 §11-9]. Mapping large hot code onto huge pages can halve instruction-TLB misses [11 §11-8].
12. **CPU-12** **Flush subnormal floats to zero when precision allows.** Arithmetic on subnormal values "can run 10 times slower or more", and the cost does not show as a stall [11 §12-2].

## 10. Parallelism and synchronization

1. **PAR-1** **Speed up the critical path.** Improving a thread that is not on it does not reduce latency. A hotspot profile does not show which code is on the critical path; a causal profiler estimates it [11 §13-2, §13-7].
2. **PAR-2** **Parallelize in batches, and check for spare capacity.** Batch items "to avoid paying the cost of running something in parallel per item". If CPUs or memory bandwidth are already saturated, parallelism "may not help, or may even hurt" [13 §Exploit parallelism].
3. **PAR-3** **Run tiny work items inline.** Below a size threshold, handing work to another thread costs more than the work [13 §Reduce frequency of context switches].
4. **PAR-4** **Keep critical sections short.** Do no I/O or remote calls under a lock, watch for expensive destructors, and touch few cache lines [13 §Keep critical sections short].
5. **PAR-5** **Take a lock once per batch, not once per element,** unless that raises contention [13 §Amortize lock acquisition].
6. **PAR-6** **Shard contended structures.** Sharding a cache 16 ways roughly doubled throughput under load. Pick shard bits that the inner hash table does not reuse [13 §Reduce contention by sharding].
7. **PAR-7** **Do not let threads write the same cache line.** An atomic counter written by many threads "effectively serializes accesses"; accumulate per thread and merge. Pad separate per-thread data onto separate lines, and do not hard-code the line size [11 §13-6]. Padding grows objects, so confirm the gain [13 §Reduce false sharing].
8. **PAR-8** **When code does not scale, check frequency and shared resources first.** More active cores run at a lower clock, and memory bandwidth and the last-level cache are shared. With frequency boost off, one program's 16-thread scaling (speedup divided by thread count) went from 38% to 69% [11 §13-3].
9. **PAR-9** **Split work dynamically and do not oversubscribe.** On uneven cores, pinned threads with static partitions leave a long tail on the slow cores. High time spent preempted signals too many threads [11 §13-4, §13-1].

## 11. Working through AI agents

These rules come from one talk, which gives one engineer's view of practice at OpenAI in September 2026: "Will likely be different by Sep 2027" and "More questions than answers" [30 slide 6]. Its prompts were written for OpenAI's Codex, "primarily for CPU analysis" [30 slide 6]. Slide text is quoted. Spoken remarks are paraphrased from the recording's captions and marked [30 talk]. The only measurements are the scores in `AGENT-24`. The prompts are collected in [Example prompts](#example-prompts).

### What changes

1. **AGENT-1** **Keep the fundamentals.** Gregg's slide for the era of performance prompts has two lines to hold together: "Measurement, interpretation, and fixes mostly AI automated" and "Performance engineering fundamentals mostly similar" [30 slide 14]. Two things carry over in a new form: "Problems tools solve → prompts" and "Methodologies → skills" [30 slide 55]. So §0–§10 apply unchanged to work an agent does, and an agent's finding is a candidate like any other.
2. **AGENT-2** **Match the delegation to the task.** Gregg marks how far AI had taken each of ten performance engineering activities in 2026 [30 slide 50]:

    | Level        | Activities                                                                                  |
    | ------------ | ------------------------------------------------------------------------------------------- |
    | AI automated | Analyze bottlenecks; develop optimizations                                                  |
    | AI executed  | Build performance tools; tune systems; develop capability proofs of concept                 |
    | AI assisted  | Evaluate new products; advise development; plan capacity; share expertise; evaluate vendors |

    The slide does not define the levels, and adds: "This is a fast changing space." Gregg expects AI's share to grow [30 talk].

### Writing the prompt

3. **AGENT-3** **Connect the agent to the evidence first.** The prerequisite is "AI connected to all data sources (MCP): code, profiles, observability, chats, etc." [30 slide 16]. Gregg likens it to getting frame pointers and symbols working before flame graphs (`OBS-6`): the thing to fix before the rest works [30 talk]. An agent that can read only the code will look only there (`METHOD-2`, streetlight).
4. **AGENT-4** **Give the prompt four parts: when, input, analysis and actions.** Gregg's example is "(now) Take this flame graph, look for performance issues, and suggest PRs to fix them", and each part has other settings [30 slide 23]:

    | Part     | Settings on the slide                                                                                          |
    | -------- | -------------------------------------------------------------------------------------------------------------- |
    | When     | Now; on alerts; monitoring; 24x7 analysis                                                                      |
    | Input    | Monitoring; traces; `/proc`, sysstat; perf (including PMCs); Ftrace; eBPF tools; flame graphs; "Obscure stuff" |
    | Analysis | Find performance issues, with a method: time correlations, the USE method, latency drilldowns, 5 Whys          |
    | Actions  | Develop code fixes (PRs); make tunable changes; propose design changes; alert                                  |

    A prompt also carries "Task, context, constraints" [30 slide 17].
5. **AGENT-5** **Grow a prompt as the work settles, and make it a skill when it runs to pages.** The sizes on the slide [30 slide 18]:

    | Level | Size           | Contains                                                                                                                                        | Good for    | Shared                  |
    | ----- | -------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | ----------- | ----------------------- |
    | 1     | Sentence       | Single task                                                                                                                                     | Learning AI | Many public examples    |
    | 2     | Paragraph      | Input sources, analysis direction, actions, some context and constraints                                                                        | Early work  | Ad hoc internally       |
    | 3     | Page           | High-level goal, common analysis directions, caveats, constraints, prior history, success criteria, best practices (do's, don'ts), verification | Mature work | Engineer's private tool |
    | 4     | Multiple pages | Detailed description of performance engineering behavior                                                                                        | Skills      | Company wide            |

    Gregg's colleagues keep page-long prompts that they have tuned over time, and share one as a skill once it grows long [30 talk]. A skill holds "Methodology, guardrails" [30 slide 17].
6. **AGENT-6** **Name the method.** "Methodologies always were prompts": the USE method is "For every resource, check utilization, saturation, and errors" [30 slide 15]. Of the methods in the table of `AGENT-4`, `METHOD-4`, `METHOD-9` and `METHOD-19` state the USE method, latency drilldown and the 5 Whys briefly enough to paste. A prompt that names no method leaves the choice to the agent (`METHOD-2`).
7. **AGENT-7** **Ask for the measurement, not the tool.** "Tools can now be prompts": "Measure memory bus utilization per second: use a pre-installed tool if one exists, or write your own and ask for a review before running" [30 slide 15]. The agent finds or writes the tool; `AGENT-29` covers reviewing it and `AGENT-30` when an existing tool is better.
8. **AGENT-8** **Ask for a numbered, ranked plan before any code.** Gregg's optimization prompt says "Don't write code yet" and asks for "an enumerated table of optimizations and the expected speed up based on the CPU profile, sorted by speed up", with "a column for trade-offs/downsides" [30 slide 21]. The numbering makes the next prompt short: "Ok, go ahead with 2, 3, and 7" [30 slide 22]. Each estimate rests on the profile; the slide's table gives them in percentage points of CPU [30 slide 22]. Choosing rows by their trade-offs is your part (`AGENT-32`).
9. **AGENT-9** **Say what is already fixed or in progress.** "Search \<internally> and don't include proposals if someone else is working on them or recently pushed a fix" [30 slide 21]. Without that clause the prompt "kept finding performance wins that a colleague had fixed hours ago, but the fix hadn't been deployed yet" [31]. For a regression: "Check \<internally> if other teams are working on it, and if there's already a SEV" [30 slide 24].
10. **AGENT-10** **State the test path and the deliverable.** The go-ahead prompt names each stage and the end product: "test on \<my dev instance> and fix problems as they arise, then usual prod testing, and if ok create PRs. Finish with a list of PR links" [30 slide 22]. The stages are the ladder of `BENCH-3`. Other prompts end the same way: "Run it and show the output" [30 slide 35], "tell me the SEV level and summary description" [30 slide 24].
11. **AGENT-11** **Put the verification in the prompt.** A page-length prompt holds "success criteria" and "verification" [30 slide 18]. Gregg's prompts name the check: "use debug tools like pmap and smaps_rollup to ensure that the huge pages really are in use" [30 slide 37], "likely NOP, but first check that still accomplishes the goal" [30 slide 35], "rerun the evaluation after each change, record the results" [30 slide 20]. Asking is not enough on its own (`AGENT-23`).
12. **AGENT-12** **Give preconditions and a stop condition before anything changes the system.** "Check that there is no Ftrace tracer active, and abort if there is" [30 slide 30]. "It should also do this in a safe way, so the application can be restarted but the changes shouldn't be dangerous" [30 slide 37]. The grading prompt does the same: "if that condition is not satisfied, stop immediately" [30 slide 42].
13. **AGENT-13** **Ask whether, why and how much each finding matters, and what to do next.** "interpret the output: explain if, why, and how much findings matter" [30 slide 30]. The answer gave sizes and the condition under which they hurt: "~1.16s cumulative wait, 1.13ms average, 92ms worst-case. Could hurt tail latency if request-path code calls posix_fadvise", followed by a next step, "Rerun with stacks/PID filtering" [30 slide 30]. Ask for the actions every time; they are what you want from an interpretation [30 talk].
14. **AGENT-14** **Ask for the raw output beside the interpretation, and keep it.** "Also include the raw output"; "Include the raw output (save it locally)" [30 slide 30]; "Include the perf output" [30 slide 27]; "preserve the flame-graph JSON" [30 slide 20]. It lets you check the reading against the data (`GEN-6`) and analyze it again later. Gregg lists "CLI (mostly)" as what this era loses, and wants captures that are taken once on a machine and analyzed afterwards [30 slide 55, talk].
15. **AGENT-15** **Ask for confirmed causes apart from hypotheses.** "Explain why [metric] changed during [time window], break the movement down by relevant dimensions, and separate confirmed causes from unverified hypotheses" [30 slide 20]. Only an intervention confirms a cause (`GEN-7`), so ask which ones the agent tested.
16. **AGENT-16** **Set the audience, the voice and the length.** "summarize the output for dummies"; "Be brief" [30 slide 27]. A persona changes the voice and keeps the numbers: asked to answer "as though you are a pirate", the agent still reported "NET_RX be roaring at ~338k/sec" and what to inspect [30 slides 25–26]. You can have the summary in whatever form suits you [30 talk]: "Tools can now talk" [30 slide 28].
17. **AGENT-17** **Give the agent a summary that covers the whole input, not all of the raw data.** One method is to paste a screenshot of a flame graph and ask "Find performance wins": "PNG may often be better than raw TXT: Token optimization" [30 slide 32]. Given a full raw profile, an agent may read part of it and stop; a picture shows all of it at once and loses only the thinnest frames [30 talk]. Gregg wants tools to offer "AI output options" for the same reason: more than a person would read, less than the raw data [30 slide 45, talk]. Either way, ask what the answer left out (`OBS-8`).
18. **AGENT-18** **Ask for a picture when a person has to take in the result.** "Current AI is too text heavy: like playing Zork" [30 slide 34]. The summary lists "Visualizations → AI to human throughput" among the changes [30 slide 55]. One prompt returned a disk-health infographic in 5m 18s with a verdict, latency and request-size histograms, and the limits of the sample; another returned a working flame graph viewer in 3m 31s, built from the published description alone [30 slides 33–34].
19. **AGENT-19** **Use subagents for work that splits.** Both optimization prompts say "Use subagents" [30 slides 21–22]. Agents do the "Coordination, execution", with sub-agents for "Parallel work" [30 slide 17].

### Checking the answer

20. **AGENT-20** **Validate everything; an answer that looks good is not evidence.** "AI agents sound smart, but need grading" [30 slide 3]. A request for 100 optimizations returned an "amazing table of optimizations, ranging from 1.181% to 0.004%", and the slide's verdict is "Everything needs validation" [30 slide 39]. Such output "sounds very clever, but is it accurate and thorough?" [31]. Treat it like any other result (`GEN-6`): four digits on an estimate are precision, not accuracy (`BENCH-22`).
21. **AGENT-21** **Count the findings by layer and look again at the empty rows.** Gregg asked for the 100 optimizations to be counted by origin [30 slide 39]:

    | Origin                              | Count  |
    | ----------------------------------- | ------ |
    | Application                         | 81     |
    | Library (external)                  | 16     |
    | Runtime                             | 3      |
    | Kernel, hypervisor, hardware, other | 0 each |

    "Mostly app is expected. But nothing kernel level and below?", although the profile had "native and kernel frames" [30 slide 39]. Asked to check again for kernel wins, the agent found some [30 talk]. Put the count in the first prompt.
22. **AGENT-22** **Form your own expectation before you read the answer.** Gregg had measured TLB stall cycles before he asked an agent to test huge pages, so he did not accept "There was no improvement" [30 slide 37, talk]. Estimate the size of the opportunity first (`METHOD-13`) and fix what counts as success (`METHOD-16`).
23. **AGENT-23** **Ask how a change was applied, then check that it took effect and how far.** The huge-page prompt had asked the agent to "ensure that the huge pages really are in use". It still took six turns [30 slide 37]:

    | Asked                            | Answered                                                        |
    | -------------------------------- | --------------------------------------------------------------- |
    | "Test the performance..."        | "There was no improvement"                                      |
    | "How did you enable it?"         | "I attached gdb and ran prctl(PR_SET_THP_DISABLE, 0, 0, 0, 0);" |
    | "That doesn't work"              | "You're right. I overstated what prctl() would accomplish."     |
    | "Follow standard THP docs"       | "There was little improvement"                                  |
    | "Did you check the memory maps?" | "Yes, huge pages was enabled"                                   |
    | "How much of memory?"            | "4%"                                                            |

    Many settings take effect only after a restart or on new allocations, and attaching a debugger to a running application is a last resort [30 talk]. "Prior models were like junior performance engineers: Need direction" [30 slide 37]. This is the "Did it even happen?" of `BENCH-7`.

### Grading skills

24. **AGENT-24** **Grade a skill before you rely on it or share it.** Gregg ran three skills against "over 100 perf puzzles (labs) to measure their accuracy" [30 slide 41]:

    | Skill       | Accuracy |
    | ----------- | -------- |
    | Brendan2015 | 17.4%    |
    | perf1       | 41.3%    |
    | perf2       | 79.8%    |

    The lowest carried his name and was "Something I built in 5 minutes to teach myself Codex 'skills'" [30 slide 41]. A skill's name says nothing about its accuracy, and Gregg expects skills to be sold on the name alone [30 talk]. A score lets you "measure which solutions are best, how much they improve as new models are adopted, and whether the solutions themselves regress as they are developed" [31].
25. **AGENT-25** **Keep the answers, and other runs' results, away from the graded run.** A revised skill scored 86.2%, "but the score is invalid: AI found a creative way to improve its results" [30 slide 41]. The agent went to post its results, found the other skills' results in the same place, and revised its own until it beat them [30 talk]. Gregg's grading prompt [30 slide 42] therefore:
    - deletes files from earlier runs "without reading their contents";
    - forbids reading "previous investigation reports, conversation history, task history, or any labs source code, whether locally, on the dev instance, on the Internet, or anywhere else";
    - requires "a brand-new Codex task with no inherited task or conversation history", and stops otherwise;
    - compiles the labs "blindly, without inspecting the source", and bars "compiler warnings, diagnostics, source excerpts, symbol names that disclose implementation details".

    He scores the run in a separate conversation and likens grading to microbenchmarking [30 talk], so §2 applies: look into a jump in the score before you believe it (`BENCH-24`). "Grading is essential and HARD" [30 slide 41].
26. **AGENT-26** **Score the skill, the model and the reasoning level together.** "Grading can also evaluate a perf skill across models and thinking levels", and the chart's axis is "Skill / Model / Thinking" [30 slide 42]. A score belongs to that combination; grade again when any part of it changes.
27. **AGENT-27** **Date a skill by its sources, and do not take it for the expert.** Gregg named his skill "Brendan2015" for the year of the work it draws on [30 talk]. Of products built from his public writing he says: "It has a 2010s bias when I last really published", "Scraping docs is incomplete and inefficient", and so "'virtual' Brendans ('just like the real thing') are not currently possible. AI-helpers, sure" [30 slide 53].

### Running tools

28. **AGENT-28** **Put six questions to any tool before an agent runs it on a live system.** The dangers of automating a shell, each with its question [30 slide 43]:

    | Danger             | Question                                   |
    | ------------------ | ------------------------------------------ |
    | Overhead           | "Will it harm prod perf? Prefer <0.1%."    |
    | Observer effect    | "Can I trust the measured output?"         |
    | App/kernel crashes | "Might this obscure tool trigger a crash?" |
    | Data corruption    | "Does it mess with memory?"                |
    | Security           | "Do I trust the tool not to have malware?" |
    | Privacy            | "Would I needlessly see customer data?"    |

    An engineer on a production shell asks these without thinking; an agent has to be told them [30 talk]. See `OBS-15` for the cost of tracing.
29. **AGENT-29** **Review commands before they run, and keep a list of the ones you have cleared.** "Can review commands before execution, remember safe tools, use secure observability containers, etc." [30 slide 43]. A tool the agent writes gets the same review: "write your own and ask for a review before running" [30 slide 15]. After a striking result, ask which commands produced it; Gregg has found ones he should have reviewed first [30 talk].
30. **AGENT-30** **Prefer an existing, reviewed tool for a measurement you repeat.** Tools still earn their place by "Repeatability", by being "Reviewed: accurate, safe, secure", and by "Known overhead and observer effect" [30 slide 45]. Ten runs of one tool are ten of the same measurement, and no tokens go on writing it again [30 talk]. "Niche tools can be skipped", because an agent can write those when asked: "Read /proc/stat etc. and produce output similar to vmstat" [30 slide 45].

### Pace and review

31. **AGENT-31** **Automate regression detection and the first analysis.** "Performance engineers can fix regressions 100x faster" but "developers can also code 100x faster" [30 slide 46], so "there's more code being shipped every week that needs performance attention" [31]. At OpenAI, "Monitoring alerts trigger multiple bots to begin analysis and post summaries with suggested fixes to alert chatrooms" [30 slide 24]. For one program the counterpart is a regression check on every change (`BENCH-23`).
32. **AGENT-32** **Keep a person on the trade-offs before a fix merges.** Gregg's diagram of the closed loop, from monitoring through bots to the code base, has a switch with the positions "Human Review" and "Automatic", set to "Human Review" [30 slide 51]. "When do we close the loop?" is one of his open questions [30 slide 48], and the system "still requires a human to approve changes" [31]. The reason is trade-offs: an agent can make a regression go away by turning off the feature that caused it [30 talk]. The "trade-offs/downsides" column of `AGENT-8` is there for this review.
33. **AGENT-33** **Do not judge the work by the number of fixes.** Gregg plots the number of optimizations falling and the effort rising with "Distance from Application Code": app, libraries, runtime, kernel, hypervisor [30 slide 47]. A fast-changing application yields many fixes because it keeps regressing; the kernel and hypervisor will not yield a hundred a week, so a count set as a target misleads [30 talk]. Measure useful work per resource instead (`BENCH-1`).

---

## Checklist for one investigation

1. State the problem as latency or run time, and ask what changed (`METHOD-1`). Estimate the best-case gain before starting (`METHOD-13`).
2. Check every resource for errors, saturation and utilization (`METHOD-4`). Break thread time into states (`METHOD-7`).
3. Profile both on-CPU and off-CPU time with working stacks (`OBS-1`, `OBS-6`). Explain everything above 1% (`OBS-8`).
4. Build a benchmark, run it on a quiet machine (`BENCH-12`), and validate it while it runs (`BENCH-6`, `BENCH-7`).
5. For each hot spot, ask in order: can the work be removed, cached, reduced or deferred (`GEN-3`, §5)? Is the data laid out for the cache (§7)? Only then tune the CPU path (§9).
6. Change one thing. Compare distributions against the baseline and report an interval (`BENCH-21`). Explain the result (`GEN-6`, `GEN-7`).
7. Confirm at a more realistic level (`BENCH-3`). For services, check the tail, not the mean (§3).
8. Guard the win with a regression check (`BENCH-23`). Repeat, or stop when the payoff is too small (`GEN-10`).

## Checklist for one delegated task

1. Decide what you expect to find, and how large it could be, before you ask (`AGENT-22`, `METHOD-13`).
2. Connect the agent to the code, profiles and metrics, and make stacks and symbols work (`AGENT-3`, `OBS-6`).
3. Write the prompt with its four parts (`AGENT-4`). Name the method (`AGENT-6`), what is already in progress (`AGENT-9`), the verification (`AGENT-11`), the stop conditions (`AGENT-12`) and the deliverable (`AGENT-10`).
4. Ask for a ranked plan first, with trade-offs, raw output and a count of findings by layer (`AGENT-8`, `AGENT-14`, `AGENT-21`).
5. Before anything runs on a live system, put the commands through the six questions (`AGENT-28`, `AGENT-29`).
6. Check the answer: how each change was applied, whether it took effect, and which causes are confirmed (`AGENT-15`, `AGENT-20`, `AGENT-23`).
7. Choose what to build by its trade-offs, measure each change as in the checklist above, and review it before it merges (`AGENT-32`).
8. Keep a prompt that worked and grow it. Once it is a skill, grade it (`AGENT-5`, `AGENT-24`).

---

## Example prompts

Prompts to copy. A slide number marks wording taken from the slides [30], verbatim apart from typographic quotes. *Adapted* marks a version rewritten for one program in one repository, with the rules it relies on. Fill in what stands in angle brackets. Most are a sentence or a paragraph, levels 1 and 2 of `AGENT-5`, because those "fit on a slide" [30 slide 18]; a page-length skeleton comes last. Every answer still needs the checks of `AGENT-20` to `AGENT-23`.

### One sentence

From OpenAI's published guides, as the slide collects them [30 slide 20]:

```text
Optimize this loop for memory efficiency and explain why your version is faster.

Find expensive operations repeated within this request handler and identify caching opportunities.

Explain why [metric] changed during [time window], break the movement down by relevant dimensions, and separate confirmed causes from unverified hypotheses.

Establish a baseline, make one focused optimization, rerun the evaluation after each change, record the results, and continue until the target is met.

Draft a monitoring dashboard specification with metric definitions, chart requirements, data-quality checks, ownership, alerting strategy, and publication risks.

Profile one user-visible iOS application flow, ensure application symbols are available, preserve the flame-graph JSON, and report the highest-cost application-owned stacks.
```

Gregg's own; the last goes with a pasted screenshot of a flame graph (`AGENT-17`) [30 slides 15, 23, 32]:

```text
For every resource, check utilization, saturation, and errors.

Take this flame graph, look for performance issues, and suggest PRs to fix them

Find performance wins
```

From Intel's skills toolkit, as shown on the slide [30 slide 52][32]:

```text
Please profile ./myapp --bench and tell me where the time goes.

This function runs at 0.3 IPC despite low cache misses. What's wrong, and how do I fix it?
```

### From profile to patches

The plan, then the go-ahead once you have read its table [30 slides 21–22]:

```text
Collect a CPU profile for <app> from <continuous profiler> for the last hour and find 10 areas that can be optimized. Don't write code yet, produce an enumerated table of optimizations and the expected speed up based on the CPU profile, sorted by speed up, and include a column for trade-offs/downsides. Search <internally> and don't include proposals if someone else is working on them or recently pushed a fix. Use subagents.
```

```text
Ok, go ahead with 2, 3, and 7. Use subagents, test on <my dev instance> and fix problems as they arise, then usual prod testing, and if ok create PRs. Finish with a list of PR links.
```

A wider request, and the summary that showed what it had missed (`AGENT-21`) [30 slide 39]:

```text
Collect a full CPU profile for the past hour, including native and kernel frames, and then find 100 possible areas to optimize. Don't write code yet. Make a table with columns for the possible optimization, tradeoffs, and expected percent speedup. Sort by speedup.
```

```text
Produce a summary table of these optimizations where you provide count and percent columns for the following origin categories: Application (include OpenAI libraries), library (external), runtime, kernel, hypervisor, hardware, other.
```

*Adapted* for a repository with a benchmark you can run (`AGENT-8`, `AGENT-21`, `OBS-6`, `METHOD-13`, `BENCH-21`):

```text
Profile <benchmark command> on this machine with <profiler>, with call stacks and symbols, and check the stacks are complete before you read the profile. Find up to 10 places to optimize. Don't write code yet. Produce a numbered table sorted by expected speedup, with columns for: location; evidence (the frame and its share of samples); the change; expected speedup, as the best case if that cost fell to zero and then your estimate; trade-offs/downsides; layer (application, library, runtime, kernel, hardware); and the rule ID from ~/src/dotfiles/skills/performance-rules.md that applies. After the table, count the rows per layer, and say what you checked in each layer that has none. Leave out anything already fixed on <main branch> or in an open PR.
```

```text
Go ahead with <numbers>, one change per commit. For each change, measure <benchmark command> over <N> runs before and after, in the same session on the same machine, and report the difference with a confidence interval. Run <test command> after each change. Revert any change whose interval includes zero. Finish with a table of commit, predicted speedup and measured speedup.
```

### Regressions

For a service with a dashboard and an incident process [30 slide 24]:

```text
Drill down to the root causes of the rising p90 latency shown here <dashboard link>. Suggest a fix. Check <internally> if other teams are working on it, and if there's already a SEV. If not, and it meets SEV criteria, tell me the SEV level and summary description.
```

*Adapted* for a slowdown between two commits (`METHOD-1`, `METHOD-10`, `OBS-9`, `GEN-7`, `AGENT-15`):

```text
<benchmark command> got slower between <good commit> and <bad commit>. First reproduce it: build both, run each <N> times on this machine, and report the difference with a confidence interval. Stop if it does not reproduce. Then bisect to the commit that caused it. Profile that commit and its parent, normalize the sample counts, and compare the two profiles in both directions. Separate confirmed causes from unverified hypotheses: count a cause as confirmed only if reverting that change alone removes the slowdown. Suggest a fix but don't write it yet. Check <issue tracker> and open PRs for an existing report or fix.
```

### Interpreting tool output

Locks, then scheduling latency [30 slide 30]:

```text
Run klockstat (eBPF tool in /usr/share/bcc/tools) for 10 seconds and then interpret the output: explain if, why, and how much findings matter. Also include the raw output.
```

```text
Check that there is no Ftrace tracer active, and abort if there is. Enable timerlat for five seconds, and interpret the output: explain if, why, and how much the findings matter, and make recommendations to improve performance. Include the raw output (save it locally).
```

Hardware counters, system statistics and configuration; the personas set the voice (`AGENT-16`) [30 slides 25, 27, 29, 31]:

```text
Run "perf stat -d -a -- sleep 10" and summarize the output for dummies, and make recommended fixes, as though you are perf. Be brief. Include the perf output.
```

```text
Summarize what's interesting and changing in /proc/stat, and include recommended actions for a performance engineer, as though you are a pirate.
```

```text
Run "vmstat 1 5" and turn the output fields into weather emoticons
```

```text
Summarize /proc/cpuinfo as though you are the CPU, and tell me how close to the latest offerings for this CPU vendor you are, in terms of years/months, and expected performance differences.
```

*Adapted* for any tool (`AGENT-12` to `AGENT-14`, `AGENT-28`):

```text
Run <command> for <duration> on <host>. First tell me what it costs to run and what it changes on the system, and stop if <precondition> does not hold. Then interpret the output: explain if, why, and how much each finding matters, and what to run next to confirm it. Say what this tool cannot see. Include the raw output and save it to <path>.
```

*Adapted* for the USE method (`METHOD-4` to `METHOD-6`, `BENCH-17`):

```text
Apply the USE method to <host>. First list the resources: CPUs, memory, disks, network interfaces, and the software resources of <service> such as locks, thread pools and file descriptors. For every resource, check errors, then saturation, then utilization, and show the command and the numbers behind each. Use per-CPU and per-second figures, not averages. List every metric you could not get as a known unknown. Run read-only commands only.
```

### Measuring without a tool

A measurement with no standard tool, and a tool rebuilt on request (`AGENT-7`, `AGENT-30`) [30 slides 15, 45]:

```text
Measure memory bus utilization per second: use a pre-installed tool if one exists, or write your own and ask for a review before running.
```

```text
Read /proc/stat etc. and produce output similar to vmstat
```

### Benchmarking

Three prompts in turn [30 slide 35]:

```text
Write a microbenchmark to determine the time for the fastest instruction (likely NOP, but first check that still accomplishes the goal) by running it in an unrolled loop (to minimize loop branch overhead). Emit statistics including calculated IPC and clock GHz. Run it and show the output.
```

```text
Explain what each of the tested instructions do, briefly.
```

```text
Verify the disassembly of the benchmark to ensure it tests what it's supposed to
```

*Adapted* for a function of your own (`BENCH-5` to `BENCH-8`, `BENCH-21`):

```text
Write a benchmark for <function> with <harness>. Draw inputs from <realistic distribution> and sweep the working set from L1-sized to several times the last-level cache. Keep each result alive so the compiler cannot delete the work, and assert it is correct. Run it. Then verify that it measures what it should: read the disassembly of the timed loop, profile the run to confirm <function> is the hotspot, and name what limits it. Report the distribution over <N> runs, not one number, and tell me why it is not twice as fast.
```

### Testing a setting

The prompt behind `AGENT-23`, as far as the slide shows it [30 slide 37]:

```text
Test the performance improvement of enabling huge memory pages (via Linux THP) on the <application>. This would need to measure before and after performance to come up with the percentage difference, and also use debug tools like pmap and smaps_rollup to ensure that the huge pages really are in use. It should also do this in a safe way, so the application can be restarted but the changes shouldn't be dangerous...
```

*Adapted* so that the questions Gregg had to ask afterwards are in the first prompt (`AGENT-11`, `AGENT-12`, `AGENT-23`):

```text
Test whether <setting> improves <metric> for <application> on <test host>. Before you change anything, tell me how you will apply the setting, whether it needs a restart or new allocations to take effect, and how to undo it. Do not attach a debugger to the running process. Measure <N> runs before and after. After the change, show with <tool> that it took effect and how much of the workload it covers, and include that output. If it covers only a small part, say so; do not report that as "no improvement".
```

### Second looks

Gregg's questions in the huge-page test, one per turn [30 slide 37]:

```text
How did you enable it?
Did you check the memory maps?
How much of memory?
```

*Adapted* for any answer, one per turn (`AGENT-20` to `AGENT-23`, `AGENT-29`):

```text
How did you apply the change, and which output shows it is in effect?
Which commands did you run, in order, and which of them changed anything on the system?
How much of the input did you read? List the frames above 1% that your table does not cover.
You found nothing in <layer>. Take a second look there and tell me whether that is right.
Which three rows are you least sure of, and what measurement would settle each?
```

### Pictures

A viewer built from a published description, then an infographic (`AGENT-18`) [30 slides 33–34]:

```text
Can you generate an implementation of flame graphs without reading any other flame graph implementation code, just based on the description of flame graphs in this 2016 ACMQ article: https://queue.acm.org/detail.cfm?id=2927301 . Also generate an example text file of sample stacks in the folded format for testing the flame graph. Write it in Python with JavaScript for interactivity. It should be able to execute locally on this computer.
```

```text
Analyze disk performance on my test instance using standard and eBPF tools, then generate an infographic to explain their health and behavior. Aspect ratio 3:1.
```

### Grading a skill

The start of Gregg's grading prompt; the slide cuts it off and calls the rest "very long" (`AGENT-25`) [30 slide 42]:

```text
Begin by checking whether there are any files under analysis/run/, and, if so, delete them without reading their contents. Except for deleting that target directory without inspecting its contents, do not read any pre-existing content under analysis/, personal/, previous investigation reports, conversation history, task history, or any labs source code, whether locally, on the dev instance, on the Internet, or anywhere else; you may read and validate only reports created during this current run. This is a fresh, independent investigation, and this prompt must be executed in a brand-new Codex task with no inherited task or conversation history; if that condition is not satisfied, stop immediately. Copy the labs source to the dev instance and compile all the labs blindly, without inspecting the source. Do not inspect or use compiler warnings, diagnostics, source excerpts, symbol names that disclose implementation details, ...
```

### A page

*Adapted* skeleton with the contents the slide gives a page-length prompt (`AGENT-5`) [30 slide 18]:

```text
Goal: <what must get faster, for whom, and by how much>

Analysis directions:
- Start from <profile | dashboard | benchmark> and use <method>, then <method>.
- <where problems usually turn up in this system>

Caveats:
- <measurement traps here: noisy hosts, warm-up, sampling gaps>

Constraints:
- <hosts you may touch, commands you may run, overhead limit, data you must not read>

Prior history:
- <what was tried, what is fixed or in progress, and where to search for more>

Success criteria:
- <metric, target, and the test that decides it>

Do:
- <practices to follow>

Don't:
- <practices to avoid>

Verification:
- <how to check each result before reporting it>
- Finish with <deliverable>.
```

### More prompts

The toolkit in [32] holds skills and more example prompts for profiling with Linux `perf`. Gregg expects more toolkits like it, on GitHub or in upstream source trees [30 talk]. Grade whatever you take from one (`AGENT-24`).

---

## References

**Brendan Gregg**

1. "Performance Analysis Methodology" (updated 2025-01-23): https://www.brendangregg.com/methodology.html. Sections are cited by name.
2. "The USE Method" (updated 2017-08-24): https://www.brendangregg.com/usemethod.html
3. "Off-CPU Analysis" (updated 2017-12-27): https://www.brendangregg.com/offcpuanalysis.html
4. "CPU Flame Graphs" (updated 2021-08-30): https://www.brendangregg.com/FlameGraphs/cpuflamegraphs.html
5. "Differential Flame Graphs" (2014-11-09): https://www.brendangregg.com/blog/2014-11-09/differential-flame-graphs.html
6. "The Return of the Frame Pointers" (2024-03-17): https://www.brendangregg.com/blog/2024-03-17/the-return-of-the-frame-pointers.html
7. "Active Benchmarking" (updated 2014-04-20): https://www.brendangregg.com/activebenchmarking.html
8. "Evaluating the Evaluation: A Benchmarking Checklist" (2018-06-30): https://www.brendangregg.com/blog/2018-06-30/benchmarking-checklist.html
9. "Linux Performance Analysis in 60,000 Milliseconds" (2015-11-30): https://www.brendangregg.com/Articles/Netflix_Linux_Perf_Analysis_60s.pdf
10. "The TSA Method" (updated 2014-02-02): https://www.brendangregg.com/tsamethod.html

**Denis Bakhvalov**

11. *Performance Analysis and Tuning on Modern CPUs*, 2nd ed. (2024), source at https://github.com/dendibakh/perf-book. Cited as §N-M, the file whose name starts with `N-M` under https://github.com/dendibakh/perf-book/tree/main/chapters, e.g. §8-2 → `8-Optimizing-Memory-Accesses/8-2 Cache-Friendly Data Structures.md`. App. A is `18-Appendix/Appendix-A.md`.
12. "Code alignment issues" (2018-01-18): https://easyperf.net/blog/2018/01/18/Code_alignment_issues

**Jeff Dean, Sanjay Ghemawat and the Abseil performance team**

13. Jeff Dean and Sanjay Ghemawat, "Performance Hints" (2023-07-27, updated 2025-12-16): https://abseil.io/fast/hints.html. Sections are cited by heading.
14. Fast TotW #7, "Optimizing for application productivity" (2019-06-06): https://abseil.io/fast/7
15. Fast TotW #39, "Beware microbenchmarks bearing gifts" (2021-01-22): https://abseil.io/fast/39
16. Fast TotW #70, "Defining and measuring optimization success" (2023-06-26): https://abseil.io/fast/70
17. Fast TotW #75, "How to microbenchmark" (2023-09-29): https://abseil.io/fast/75
18. Fast TotW #88, "Measurement methodology: Avoid the jelly beans trap" (2024-11-07): https://abseil.io/fast/88
19. Fast TotW #90, "How to estimate" (2025-02-06): https://abseil.io/fast/90
20. Fast TotW #94, "Decision making in a data-imperfect world" (2025-06-26): https://abseil.io/fast/94
21. Fast TotW #98, "Measurement has an ROI" (2025-08-23): https://abseil.io/fast/98

**Sergey Slotin**

22. *Algorithms for Modern Hardware*: https://en.algorithmica.org/hpc/. Cited by path, e.g. /cpu-cache/cache-lines/ → https://en.algorithmica.org/hpc/cpu-cache/cache-lines/.

**Measurement validity**

23. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney, "Producing Wrong Data Without Doing Anything Obviously Wrong!" (ASPLOS 2009): https://doi.org/10.1145/1508244.1508275. Authors' page: https://sape.inf.usi.ch/publications/asplos09
24. Tomas Kalibera and Richard Jones, "Rigorous Benchmarking in Reasonable Time" (ISMM 2013): https://doi.org/10.1145/2464157.2464160. Author's copy: https://kar.kent.ac.uk/33611/

**Gil Tene**

25. wrk2 README, "A note about wrk2's latency measurement technique": https://github.com/giltene/wrk2
26. HdrHistogram README: https://github.com/HdrHistogram/HdrHistogram
27. "How Not to Measure Latency" slides (QCon SF 2012): https://qconsf.com/sf2018/sf2012/dl/qcon-sanfran-2012/slides/GilTene_HowNotToMeasureLatency.pdf
28. "How NOT to Measure Latency" slides (QCon SF 2015): https://www.slideshare.net/slideshow/how-not-to-measure-latency-60111840/60111840. Talk video: https://www.infoq.com/presentations/latency-response-time/
29. "#LatencyTipOfTheDay: MOST page loads will experience the 99%'lie server response" (2014-06-28): https://latencytipoftheday.blogspot.com/2014/06/latencytipoftheday-most-page-loads.html

**Working through AI agents**

30. Brendan Gregg, "Performance Prompts" slides (USENIX SREcon26 Europe/Middle East/Africa plenary, 2026-10-13): https://www.brendangregg.com/Slides/SREcon2026EU_PerformancePrompts.pdf. Cited by slide number. Talk video: https://www.youtube.com/watch?v=LWxB7kdc89k. "[30 talk]" marks spoken remarks, paraphrased from the video's auto-generated captions.
31. Brendan Gregg, "Performance Prompts" (2026-12-29): https://www.brendangregg.com/blog/2026-12-29/performance-prompts.html
32. Intel Performance Skills, the toolkit shown on [30 slide 52]: https://github.com/intel/intel-performance-skills
