# Cloudflare Cost Rules

Rules for finding and removing Cloudflare spend that buys nothing: flat add-ons nobody uses, meters that run on work that does nothing, seats held by people who have left, and data kept by default. Each rule cites its source. Prices are list prices as the cited page printed them on 2026-11-30; re-check a price before you rely on it. Cloudflare changes pricing often: the Workers log prices in `SCRIPT-3` apply from December 1, 2026.

The advice is conservative. Every saving is paired with what it gives up, and the limits that stop spending are described with what else they stop.

Sibling files: [aws-cost-rules.md](aws-cost-rules.md) and [gcp-cost-rules.md](gcp-cost-rules.md). The AWS file holds the provider-neutral method: principles (`SPEND`), proving that something is unused (`PROOF`) and removing it safely (`CUT`). The method families in this file add only what is specific to Cloudflare.

## How to use this file

- **Rule IDs are stable.** Cite a rule as `ZONE-3` or `STATE-1` in findings, tickets and commit messages. When you add a rule, append it to its section with the next number. Never renumber existing rules. Family names differ from those in the other rule files in this directory, so an ID identifies its file.
- **Families:**
  - `FRUGAL`: principles specific to Cloudflare billing
  - `INVOICE`: finding candidates in invoices, subscriptions and billable usage
  - `SIGNAL`: proving that something is unused
  - `CANCEL`: removing it safely
  - `CAP`: alerts, limits and what they stop
  - `ZONE`: zone plans and zone add-ons
  - `MEDIA`: Images and Stream
  - `SCRIPT`: Workers, Pages and their logs
  - `STATE`: Durable Objects, KV, D1, Queues and Workflows
  - `BUCKET`: R2
  - `SEAT`: Zero Trust seats and add-ons
- **Method and catalog.** `FRUGAL`, `INVOICE`, `SIGNAL`, `CANCEL` and `CAP` are the method and apply to every finding. The other families are a catalog of specific findings. Each catalog rule starts with its finding class in italics.
- **A catalog rule names a candidate, not a finding.** It becomes a finding when you have a dollar figure from an invoice (`INVOICE`), evidence that nothing depends on it (`SIGNAL`) and an owner who agrees.
- **Audit commands only read.** Every command in an Audit commands block is an HTTP `GET` against the Cloudflare API with a token from the environment. Use a token with read-only permissions. None of the commands has been run against a live account; paths and response fields were checked against Cloudflare's published OpenAPI schema.

## Finding classes

Give every finding one class. The classes are the same in every cost rules file in this directory, so a finding's class means the same thing on every provider. The table runs from least to most risk to a running workload, which is also the order to work in.

| Class | The money buys | Usual action | What you risk | Undo |
|---|---|---|---|---|
| `add-on` | A paid feature layered on a service that works without it | Turn the feature off | A detection or diagnostic signal, not the workload | Turn it on again; the gap in history stays |
| `duplicate` | A second copy of data you already collect, deliver or evaluate | Keep one copy | Nothing, if the copy you keep is complete | Re-create the copy |
| `overscope` | A feature you need, collecting more than you need | Narrow it to fewer events, resource types, Regions or log levels | A blind spot in what you excluded | Widen it again |
| `retention` | Data kept past its use, usually because the default is forever | Set an expiry or lifecycle rule | Expired data does not come back; legal retention periods | None after expiry |
| `orphan` | A resource whose consumer is gone | Back up, then delete | Something undocumented still points at it | Restore from the backup or template |
| `idle` | A resource that is attached and running but does no work | Stop, schedule or delete | Standby, disaster-recovery and periodic workloads look idle | Start it again |
| `path` | Traffic or requests on a metered route when a cheaper one exists | Reroute | A change in the request path | Revert the route |
| `legacy` | An old version or generation priced above the current one | Upgrade or migrate | The upgrade itself | Often none |
| `oversize` | A resource that does real work but is larger than the work | Rightsize or autoscale | Performance and headroom | Size back up |
| `rate` | Steady usage paid at on-demand rates | Buy a commitment | Paying for the commitment after the usage goes away | None until it expires |

Report each finding in this shape:

```text
Finding:  <one line>
Class:    add-on | duplicate | overscope | retention | orphan | idle | path | legacy | oversize | rate
Rule:     <rule ID>
Cost:     $<n> per month, from <invoice line item>, <period>
Evidence: <source, window, result, and what that source cannot see>
Owner:    <who agreed>
Action:   <exact change>
Undo:     <how to reverse it, or "none">
Lost:     <signal or data given up>
```

## Sources

### Primary

| Source | Author | Why it matters |
|---|---|---|
| Billing documentation [1] | Cloudflare | How invoices mix flat and metered charges, Cloudflare's own list of cost reductions, and the stated limits of alerts and spending limits. |
| Account, audit log and API documentation [2, 3] | Cloudflare | What removing a zone cancels, how long audit logs last, and the usage endpoints. |
| Workers, Durable Objects and data product pricing pages [4–6] | Cloudflare | What each meter counts, which requests are free, and the documented controls. |
| R2 pricing and lifecycle pages [7] | Cloudflare | Operation classes, storage-class minimums, and the one lifecycle default. |
| Application service and Zero Trust pages [8–10] | Cloudflare | Billing dimension and usage view for each add-on, and when a seat is billed. |

### Additional (best hits only)

| Source | Author | Focus |
|---|---|---|
| Cloudflare Blog pricing posts [11] | Cloudflare staff | Why Workers bill CPU time, and what spending limits do when they trigger. |
| R2 cost comparisons [12] | Vantage | Where R2 is not the cheap option: cold archives. |
| "The Compelling Economics of Cloudflare R2" (2021) [13] | Corey Quinn | Where R2 is the cheap option: egress. |
| "The $1,200 Cloudflare Bill Hiding in My Vibe-Coded App" (2026) [14] | Aaron Edwards | A first-person account of a D1 bill driven by rows scanned. |

---

## 0. Principles

The provider-neutral principles are `SPEND-1` to `SPEND-10` in [aws-cost-rules.md](aws-cost-rules.md). These add what is specific to Cloudflare.

1. **FRUGAL-1** **Separate flat charges from metered ones; they fail differently.** "At the end of each billing period, Cloudflare generates an invoice that includes both flat-rate charges for the upcoming period and usage-based charges for the period that just ended." Flat charges are paid whether used or not: "Add-on services with flat monthly fees — such as Load Balancing, Argo Smart Routing, Images Stream Bundle, or Cache Reserve — are billed at the start of each billing period" [1 how billing works]. A flat charge wastes a fixed amount quietly. A meter can run away.
2. **FRUGAL-2** **Raise the cache hit ratio first, and know where the cache does not help.** "Optimizing your cache hit ratio is the single most effective way to reduce usage-based charges" [1 how charges accrue]. The exception is compute that sits in front of the cache: "Since Cloudflare Workers runs before the Cloudflare cache, the caching of a request still incurs costs" [4 pricing].
3. **FRUGAL-3** **Read what each meter counts before you estimate a bill.** The unit is rarely the one you would guess. D1 counts rows scanned: "A query that scans an entire table to return a single row is billed for every row it scans" [6 D1 pricing]. Queues count messages: "Operations are per message, not per batch" [6 Queues pricing]. Durable Objects count time at a fixed size: "Duration billing charges for the 128 MB of memory your Durable Object is allocated, regardless of actual usage" [5 pricing]. Stream counts what the player fetched: "Client-side preloading and buffering is counted as billable delivery" [9 Stream pricing].
4. **FRUGAL-4** **Expect rounding up and minimum terms.** R2 pricing says "Cloudflare rounds up your usage to the next billing unit" [7 pricing]. "By purchasing a subscription, you agree to a minimum one month purchase obligation" [1 billing policy]. Small usage is not billed proportionally small.

## 1. Finding candidates

1. **INVOICE-1** **Start from the invoice; the usage dashboard leaves out flat charges.** "The dashboard shows usage-based overage charges only. Fixed-fee plan subscriptions (for example, a Pro plan) are not included" [1 billable usage]. Plans are per domain and add up: "if you have 20 domains on the Pro plan at $25/month, you will see a single line item for 20 x $25 = $500" [1 how billing works].
2. **INVOICE-2** **Read a zero line as an active product.** "Even if you did not use a dimension during the billing period, it appears on the invoice at $0.00. This is expected — it confirms the product is active and shows that no charges were incurred for that specific dimension" [1 how billing works]. A product that is active with no usage is a candidate for cancelling its flat fee.
3. **INVOICE-3** **Break each add-on into its line items.** "Some add-ons have multiple sub-line items (for example, Load Balancing shows separate lines for pools, origins, health check intervals, and health check regions)" [1 how billing works]. Each line maps to a setting you can change.
4. **INVOICE-4** **Use the billable usage dashboard for daily metered cost.** "Review the billable usage dashboard weekly to identify cost trends" [1 optimize costs]. It matches the invoice only once the billing period ends: "The total usage cost shown at the end of a completed billing period matches the usage overage charges on the corresponding invoice" [1 billable usage].
5. **INVOICE-5** **Query usage by API with care.** The newer endpoint returns one row per day: "Each record represents one billable metric for one account on one day" [3 usage v2]. The older one has a trap: "The provided time range must include the subscription billing cycle anchor day, otherwise no usage data is returned" [3 usage v1]. An empty answer is not zero usage. The API reference marks both as Alpha.
6. **INVOICE-6** **Treat a mid-cycle invoice as an alarm.** "When your combined usage charges across all usage-based products reach a certain level during a billing cycle, Cloudflare generates a mid-cycle invoice and charges your payment method on file" [1 threshold billing]. It is not a cap, and it fires only once: "The threshold fires once per account. After a threshold invoice is generated, your account returns to standard end-of-cycle billing" [1 threshold billing].
7. **INVOICE-7** **On an Enterprise contract, expect the self-serve tools to be missing.** "The billable usage dashboard is available to Pay-as-you-go accounts only. Enterprise contract accounts are not supported" [1 billable usage]. "Usage-based billing notifications are available to Pay-as-you-go accounts only. Most Enterprise contract accounts are not supported" [2 notifications]. Use each product's analytics and the contract's own usage reports.

Audit commands:

```sh
API=https://api.cloudflare.com/client/v4
AUTH="Authorization: Bearer $CLOUDFLARE_API_TOKEN"

# Zones with their plan and status.
curl -s -H "$AUTH" "$API/zones?per_page=50" |
  jq -r '.result[] | [.plan.name, .status, .name] | @tsv' | sort

# Account subscriptions: flat add-ons and usage products.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/subscriptions" |
  jq -r '.result[] | [.price, .frequency, .state, .rate_plan.public_name] | @tsv'

# Daily billable usage per metric. Pay-as-you-go accounts; the endpoint is marked Alpha.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/billable/usage?from=2026-11-01&to=2026-11-30" |
  jq -r '.result[] | [.ChargePeriodStart, .x_ProductFamilyName, .x_BillableMetricName, .BilledCost] | @tsv'
```

## 2. Proving that something is unused

The general rules are `PROOF-1` to `PROOF-11` in [aws-cost-rules.md](aws-cost-rules.md). These add the Cloudflare evidence sources.

1. **SIGNAL-1** **Use each product's own analytics to see whether it does anything.** Argo: "Detailed performance data within Origin Performance (Argo) will only display if Argo has routed at least 500 origin requests within the last 48 hours" [8 Argo analytics]. Load Balancing: "Load balancing requests are the number of uncached requests made by your load balancer" [8 load balancer analytics]. Cache Reserve: "Cache Reserve monthly operations and storage usage are viewable in the dashboard" [8 Cache Reserve]. R2: "Per-bucket analytics for R2 are available in the Cloudflare dashboard" [7 metrics].
2. **SIGNAL-2** **Mind the short windows.** "Metrics can be queried for a maximum range of 31 days" [7 metrics]. A month of zero traffic does not rule out a quarterly job. For a longer history, compare the product's line item across past invoices.
3. **SIGNAL-3** **Find who turned it on in the audit log, and who could have.** "Audit logs are retained for 18 months before being deleted. No additional setup is required." The dashboard shows less: "In the Audit Logs v2 UI, queries are limited to the most recent 90 days for performance reasons" [2 audit logs]. There are gaps: "Most beta features will not appear in audit logs until they are out of beta" [2 audit logs v1]. The roles narrow the search: "The Billing role can view invoices and manage payment methods but cannot change subscriptions. The Administrator role can change subscriptions but cannot manage payment methods" [1 FAQ].

Audit commands:

```sh
# Who changed what in one month. Both dates are required.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/logs/audit?since=2026-10-01&before=2026-11-01" |
  jq -r '.result[] | [.action.time, .actor.email, .action.type, .resource.product] | @tsv'
```

## 3. Removing it safely

The general rules are `CUT-1` to `CUT-8` in [aws-cost-rules.md](aws-cost-rules.md). These add the Cloudflare specifics.

1. **CANCEL-1** **Cancel explicitly; moving DNS away is not cancelling.** "Changing the DNS on your domain does not cancel your account or active subscriptions. You must explicitly cancel subscriptions through the Cloudflare dashboard." Some need two steps: "For some subscriptions, you must turn off the product feature before you cancel the billing subscription" [1 cancel].
2. **CANCEL-2** **Expect no refund, and act a day early.** "You are billed for the full billing period in which you cancel and no refunds are issued for unused time. After cancellation, you retain access to paid services through the end of the current billing period" [1 cancel]. "Make any plan changes or cancellations at least 24 hours before your billing date to avoid timing issues" [1 how billing works].
3. **CANCEL-3** **Do not remove a zone to pause it.** "Removing your domain cancels all active subscriptions on that domain, which will not be refunded per our billing policy. If you add this domain back to Cloudflare later, you will need to re-purchase all subscriptions" [2 remove a domain]. Check that the add-on is still sold to your plan before you cancel it, because packaging changes. One example: "Smart Shield Advanced is not currently available for Free, Pro, and Business customers" [8 Smart Shield].
4. **CANCEL-4** **Clean up what a downgrade leaves billable.** "If you continue to use more page rules than is allowed by your plan limit, you may be charged for additional rules. Remove excess rules and cancel additional subscriptions if you do not want to be charged" [1 change plan].
5. **CANCEL-5** **Know which steps cannot be undone.** Buckets: "Emptying a bucket is irreversible. All objects in the bucket are permanently deleted" [7 delete buckets]. Seats: "Removing a user will delete all device registrations associated with the user" [10 seats]. Renewals: "All renewals are final and Cloudflare will not issue refunds" [9 Registrar]. Accounts: "Once deleted, the invoices will no longer be accessible and cannot be re-sent to you" [2 delete account].
6. **CANCEL-6** **Keep the payment method valid on accounts that hold data.** "If you do not update your payment method within 30 days, the data related to any usage-based billing service(s) may be deleted" [1 billing policy]. Before that, "If payment is not resolved within the grace period, your account is automatically downgraded to the Free plan" [1 how billing works]. A forgotten test account with a dead card is a data-loss risk, not a saving.
7. **CANCEL-7** **Confirm on the next two invoices.** Flat fees are billed in advance and usage in arrears (`FRUGAL-1`), so the next invoice should drop the flat fee but still show a meter you stopped. The invoice after it should show neither.

## 4. Alerts, limits and what they stop

1. **CAP-1** **Set a budget alert, and do not mistake it for a control.** "Budget alerts are informational only. They do not pause or limit usage" [1 budget alerts]. Per-product notices are the same: "The email notifications are for informational purposes only. Actual usage and billing may vary" [1 usage-based billing]. Cloudflare's own summary: "informing is not the same as controlling" [11 Spend Management].
2. **CAP-2** **Put a CPU limit on every Worker.** Cloudflare's example: "if you have a Worker with a p99 CPU time of 15ms, you might use this to set a max CPU limit of 40ms" [11 Workers pricing]. The setting is `cpu_ms` under `limits` in the Wrangler configuration. What it costs: "If your Worker starts hitting the limit consistently, its execution will be terminated according to the limit configured" [4 limits].
3. **CAP-3** **Use spending limits for Workers and Durable Objects, and know their edges.** "When the limit is reached, a blocking policy is enforced and your product is paused automatically" [11 Spend Management]. Each limit covers one product: "A Workers limit does not include Durable Objects, Workers AI, Workers KV, R2, or other products used by your application." It is not an exact ceiling: "A limit does not guarantee a maximum invoice amount. Usage reporting and blocking take time, and some charges continue during a pause." It can be silent: "Spending limits created in the dashboard do not automatically have an email recipient" [1 spending limits].
4. **CAP-4** **Plan for what a limit stops.** It is account-wide: "For example, a test Worker can reach the shared limit and interrupt a production Worker in the same account" [4 spending limits]. Background work stops: "Cron Triggers and Queue consumer invocations are paused, but static assets continue to be served" [11 Spend Management]. Scheduled work can be lost: "An alarm scheduled more than seven days ago is deleted while held" [5 spending limits]. Keep test and production in separate accounts if you set a low limit.
5. **CAP-5** **Bound every other meter in code, because no limit covers it.** Spending limits exist only for Workers and Durable Objects [1 spending limits]. D1, R2, KV, Queues and logs have none. Cap retries, because in Queues "Each retry incurs a read operation" [6 Queues pricing]. Review the queries, loops and alarms that can repeat without a person noticing (`STATE-2`, `STATE-3`).

Audit commands:

```sh
# Spending limits in force, with their thresholds.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/billing/spend-policies" |
  jq -r '.result[] | [.product_id, .enabled, .threshold_cents, .action] | @tsv'
```

## 5. Zone plans and add-ons

1. **ZONE-1** *(add-on)* **Check that Argo Smart Routing carries traffic and helps.** It is billed by origin transfer: "Metered per GB transferred between Cloudflare and your origin. First 1 GB included" [1 how charges accrue]. The invoice example shows a $5 base and $0.10 per further gigabyte [1 how billing works]. Attack traffic is excluded: "If Cloudflare mitigates attacks on your site - whether through DDoS protection, the WAF, or other mechanisms - that traffic will not be included in any charges for Argo Smart Routing" [8 Argo billing]. For evidence, read the Argo analytics (`SIGNAL-1`). Turning it off gives up faster routes to the origin for uncached requests, so compare response times before and after.
2. **ZONE-2** *(path)* **Turn on Tiered Cache before paying for more origin transfer.** Cloudflare lists "Use tiered caching to reduce origin pulls" among its own cost reductions [1 optimize costs]. Tiered Cache with the Smart topology is available on every plan; the other topologies are Enterprise only [8 Tiered Cache].
3. **ZONE-3** *(retention)* **Empty Cache Reserve when you stop using it; pausing keeps the storage bill.** "Pausing Cache Reserve means that Cloudflare's network will no longer use Cache Reserve to serve data, but resources will remain in storage until they are purged or expired." Most purges do not help: "Purging by tag, hostname, prefix, or everything does not delete it right away. Matching content continues to incur storage costs until a later request replaces it or its retention period ends." Running it alone costs more: "Using Cache Reserve without Tiered Cache may result in higher storage operation costs" [8 Cache Reserve].
4. **ZONE-4** *(overscope)* **Trim Load Balancing health checks to the regions and interval you need.** "For each option selected in a pool's Health Monitor Regions, Cloudflare sends health monitor requests from three separate data centers in that region" [8 monitors]. Cloudflare's own advice: "Use fewer health check regions where regional redundancy is not critical" and "Set health check intervals to the longest acceptable value for your availability requirements" [1 optimize costs]. You lose speed of failure detection, so set the interval from the outage you can tolerate.
5. **ZONE-5** *(orphan)* **Delete load balancers, pools and monitors that route nothing.** The base fee is flat (`FRUGAL-1`). The request count in Load Balancing analytics is the evidence (`SIGNAL-1`).
6. **ZONE-6** *(orphan)* **Delete custom hostnames that never validated.** "Each custom hostname counts toward usage until you delete it. This includes hostnames that are pending validation or activation." Nothing stops the count: "The assigned quota is a soft limit. When usage reaches this limit, you can continue creating custom hostnames" [9 SaaS quotas].
7. **ZONE-7** *(add-on)* **Before cancelling Advanced Certificate Manager, list what depends on it.** "Total TLS is available for domains that have purchased Advanced Certificate Manager and are currently using a full DNS setup" [9 Total TLS]. Cancelling removes certificates for hostnames the universal certificate does not cover, which is an outage for those hostnames. Keep it if any advanced certificate covers a live hostname.
8. **ZONE-8** *(add-on)* **Put each zone on the lowest plan whose features it uses.** Plans are billed per zone (`INVOICE-1`): Pro is $25 a month and Business $250 a month when billed monthly [9 plans]. A downgrade removes plan features. One example: "One basic waiting room is included in all Business and Enterprise plans" [9 Waiting Room]. See `CANCEL-4` for what a downgrade leaves behind.
9. **ZONE-9** *(orphan)* **Cancel plans and add-ons on zones that left Cloudflare.** Moving nameservers away does not cancel anything (`CANCEL-1`). A paid plan on a zone whose status is not `active` is a candidate.
10. **ZONE-10** *(orphan)* **Turn off auto-renew on domains you will not keep, a month ahead.** "Cloudflare Registrar enrolls your domain to auto-renew by default." "The first auto-renew attempt will occur approximately 30 days prior to expiration. If you wish to disable auto-renew, do so at least 30 days prior to the expiration date" [9 Registrar]. Renewals are not refunded (`CANCEL-5`).

Audit commands:

```sh
# One zone: Argo and Cache Reserve settings, custom hostnames by status, Logpush jobs.
curl -s -H "$AUTH" "$API/zones/$ZONE_ID/argo/smart_routing" | jq -r '.result.value'
curl -s -H "$AUTH" "$API/zones/$ZONE_ID/cache/cache_reserve" | jq -r '.result.value'
curl -s -H "$AUTH" "$API/zones/$ZONE_ID/custom_hostnames?per_page=50" |
  jq -r '.result[] | [.status, .ssl.status, .created_at, .hostname] | @tsv' | sort
curl -s -H "$AUTH" "$API/zones/$ZONE_ID/logpush/jobs" |
  jq -r '.result[] | [.dataset, .enabled, .name] | @tsv'

# Load balancer pools with their endpoint count and health check regions.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/load_balancers/pools" |
  jq -r '.result[] | [.name, .enabled, (.origins | length), ((.check_regions // []) | join(","))] | @tsv'

# Registered domains with expiry and auto-renew.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/registrar/registrations" |
  jq -r '.result[] | [.expires_at, .auto_renew, .domain_name] | @tsv' | sort
```

## 6. Images and Stream

1. **MEDIA-1** *(overscope)* **Stop players from preloading video nobody watches.** "Client-side preloading and buffering is counted as billable delivery" [9 Stream pricing]. Cloudflare also lists "Set appropriate cache headers on Stream embed pages" among its cost reductions [1 optimize costs].
2. **MEDIA-2** *(retention)* **Delete recordings and uploads nobody plays.** "A live broadcast with no viewers will cost $0 for minutes delivered, but the recording of the broadcast will count toward minutes of video stored" [9 Stream pricing]. Storage is bought in advance in blocks, so check stored minutes against the purchased block before buying another.
3. **MEDIA-3** *(overscope)* **Bound the set of image variants.** The paid meter is unique transformations: "First 5,000 unique transformations included + $0.50 / 1,000 unique transformations / month" [9 Images pricing]. If callers can request any width, the set of unique transformations has no bound, so allow a fixed list of sizes. Deliveries are counted narrowly: "Cloudflare counts an image delivery as a billable request only when the response has an HTTP 200 status code and is larger than 1,024 bytes." The Free plan fails closed instead of billing: "You will not be charged for exceeding the limits in the Free plan" [9 Images pricing].

## 7. Workers, Pages and logs

1. **SCRIPT-1** *(overscope)* **Do not run a Worker for requests that static assets can serve.** "Requests to static assets are free and unlimited" [4 pricing]. Two settings undo that. The `run_worker_first` option is documented as: "Controls whether to invoke the Worker script regardless of a request which would have otherwise matched an asset" [4 assets binding]. In Pages, "once you add Functions on a Pages project, all requests by default will invoke your Function" [4 Pages routing], unless a `_routes.json` file excludes the static paths.
2. **SCRIPT-2** *(path)* **Keep Workers off routes that only need the cache.** The cache does not shield a Worker (`FRUGAL-2`), so a route pattern that covers a whole zone bills every request. Narrow the route to the paths that need code.
3. **SCRIPT-3** *(overscope)* **Set a log sampling rate on high-traffic Workers.** Logging is on without a decision: "All newly created Workers will come with the observability setting enabled by default." It logs everything: "If head_sampling_rate is unspecified, it is configured to a default value of 1 (100%)." What sampling loses: alerts on sampled logs "can omit individual warnings, so choose a sampling rate appropriate for the events you monitor" [4 Workers Logs]. Logs are priced by volume, at $0.25 per GB ingested and $0.10 per GB-month stored beyond the included amount. "This pricing takes effect on December 1, 2026." There is no automatic stop: "On Paid, Cloudflare keeps ingesting and storing data. Usage beyond your allowance is billed at the rates in the plans table" [4 observability pricing].
4. **SCRIPT-4** *(duplicate)* **Keep Worker logs in one place.** Cloudflare lists "Use Workers Logs for log retention instead of Logpush" among its cost reductions [1 optimize costs]. If you keep Logpush, filter it: "Workers Logpush charges for request logs that reach your end destination after applying filtering or sampling" [4 Workers Logpush].
5. **SCRIPT-5** *(path)* **Serve large objects from R2 directly, not through a Worker.** Cloudflare's suggestion is presigned URLs "for direct client access instead of proxying through Workers" [1 optimize costs]. A cached custom domain in front of the bucket does the same for public objects (`BUCKET-1`).
6. **SCRIPT-6** *(idle)* **Close browser sessions and let containers sleep.** A browser session bills until it closes: "the session may stay active after the last script execution, so total billed time may be higher" [6 Browser Run pricing]. A container bills until it sleeps: "Charges stop after the container instance goes to sleep, which can happen automatically after a timeout" [6 Containers pricing].

Audit commands:

```sh
# Workers with their Logpush and log sampling settings.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/workers/scripts" |
  jq -r '.result[] | [.id, .modified_on, .logpush, .observability.enabled, .observability.head_sampling_rate] | @tsv'
```

## 8. Durable Objects, KV, D1, Queues and Workflows

1. **STATE-1** *(idle)* **Let Durable Objects hibernate.** Duration is billed while an object is in memory and cannot hibernate, and free otherwise: "Durable Objects that are idle and eligible for hibernation are not billed for duration, even before the runtime has hibernated them." For WebSockets: "It is recommended to use the WebSocket Hibernation API to avoid incurring duration charges once all event handlers finish running." Outstanding work blocks it: "Pending I/O operations keep an object in memory for up to 15 minutes each. The object incurs duration charges during that time" [5 pricing]. What hibernation costs: "When hibernated, the in-memory state is discarded, so ensure you persist all important information in the Durable Object's storage" [5 lifecycle].
2. **STATE-2** *(overscope)* **Reject bad requests before they reach a Durable Object, and bound anything that reschedules itself.** "Both Workers and Durable Objects are billed based on the number of requests. Validate requests in your Worker to avoid billing for invalid requests against a Durable Object" [5 WebSockets]. An alarm that sets its next alarm with no delay or retry limit is a loop with a bill. Give it a minimum delay and a maximum number of attempts.
3. **STATE-3** *(overscope)* **Index the D1 queries that scan.** "Most unexpectedly large D1 bills come from a small number of frequently run queries that each read (or write) far more rows than they return" [6 D1 indexes]. One developer's account of such a bill: "D1 does not bill a read query based on the number of rows it returns. It bills based on the number of rows the database reads while executing it." His two fixes: "An index reduces the rows touched by one execution. A cache reduces the number of executions" [14]. An index has a write cost: "Indexes will add an additional written row when writes include the indexed column, as there are two rows written: one to the table itself, and one to the index" [6 D1 pricing]. Every query result carries `meta.rows_read`, which is the number to watch.
4. **STATE-4** *(overscope)* **Count KV misses, writes and bulk reads.** "All operations incur charges, including fetches for non-existent keys" [6 KV pricing]. Writes, deletes and lists cost ten times what reads do [6 KV pricing]. "Bulk read operations are billed by the amount of keys read in a bulk read operation" [6 KV pricing]. KV suits data that is read far more than it is written.
5. **STATE-5** *(overscope)* **Size queue cost per message and per retry.** "In most cases, it takes 3 operations to deliver a message: 1 write, 1 read, and 1 delete." Batching does not change the count (`FRUGAL-3`), and failures add to it (`CAP-5`) [6 Queues pricing].
6. **STATE-6** *(retention)* **Delete stored state you no longer read.** "Durable Objects will be billed for stored data until the data is removed" [5 pricing]. Workflows keep finished runs: "Storage is calculated across all instances, and includes running, errored, sleeping, and completed instances" [6 Workflows pricing]. Shorten the retention of finished instances if you do not inspect them.

## 9. R2

Egress is free: "There are no charges for egress bandwidth for any storage class" [7 pricing]. The bill is storage, operations and, in the Infrequent Access class, retrieval.

1. **BUCKET-1** *(path)* **Put a cache in front of public buckets.** Cached reads never reach the meter: "cached objects do not hit R2" [1 optimize costs]. It is not automatic: "By default, only certain file types are cached. To cache all files in your bucket, you must set a Cache Everything page rule" [7 public buckets]. The development URL is not a production path: it "is not intended for production usage and has a variable rate limit applied to it" [7 limits].
2. **BUCKET-2** *(retention)* **Add expiry rules; the only default covers unfinished uploads.** "Buckets have a default lifecycle rule to expire multipart uploads seven days after initiation" [7 lifecycles]. Everything else stays until a rule or a person deletes it. Deleting objects is itself free of operation charges [7 pricing].
3. **BUCKET-3** *(path)* **Move data to Infrequent Access only if it is large, long-lived and rarely read.** The free tier is lost: "The free tier only applies to Standard storage, and does not apply to Infrequent Access storage." There is a minimum term: "For objects stored in Infrequent Access storage, you will be charged for the object for the minimum storage duration even if the object was deleted, moved, or replaced before the specified duration." Reads cost extra: "Data retrieval fees apply when you access or retrieve data from the Infrequent Access storage class. This includes any time objects are read or copied" [7 pricing]. The move is metered: "When an object is transitioned from Standard storage to Infrequent Access storage, a Class A operation is incurred" [7 lifecycles]. A lifecycle rule cannot undo it: "Once an object is stored in Infrequent Access, it cannot be transitioned to Standard Access using lifecycle policies" [7 storage classes].
4. **BUCKET-4** *(path)* **Do not pick R2 for a cold archive just because egress is free.** R2 earns its place on egress. Corey Quinn's sum for one heavily downloaded object: "My pure Cloudflare cost for this is 1.5¢ for the storage, $0 for the transfer" [13]. For data that is stored and rarely read, the comparison reverses. In one 2022 model of 500 TB, updated in 2024, "For R2, there are no storage tiers, and this data costs $7,500 to store" against $2,022 on S3 Intelligent-Tiering [12 R2 and S3]. Infrequent Access does not close the gap: "it is not intended for archival storage" [12 R2 and GCS].
5. **BUCKET-5** *(orphan)* **Before deleting a bucket, check its metrics and both of its public paths.** The metrics view is per bucket and covers at most 31 days (`SIGNAL-1`, `SIGNAL-2`). A bucket can be reachable through a custom domain and through its development URL separately, so check both before you conclude that nothing reads it. Deletion is final (`CANCEL-5`).

Audit commands:

```sh
# Buckets, then one bucket's lifecycle rules.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/r2/buckets" |
  jq -r '.result.buckets[] | [.creation_date, .storage_class, .name] | @tsv' | sort
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/r2/buckets/$BUCKET/lifecycle" | jq '.result.rules'
```

## 10. Zero Trust seats

1. **SEAT-1** *(idle)* **Remove users who no longer log in; revoking is not removing.** "A user consumes a seat when they perform an authentication event." Revoking keeps the charge: "When you revoke a user, this action will terminate active sessions, but will not remove the user's consumption of an active seat." Removing ends it: "You can remove a single user or all users at any time, and those users will immediately stop counting against the seat count defined in your subscription" [10 seats]. Removing also deletes the user's device registrations (`CANCEL-5`), so they must enroll again if they return.
2. **SEAT-2** *(idle)* **Turn on seat expiration.** It is off until you enable it: "By default, inactive users will not be automatically removed from your account." Once enabled, "Cloudflare One can automatically remove any user who does not log in to an Access application or whose device does not show any Gateway activity for the specified period (between one month and one year)" [10 seats]. Pick a period longer than your longest normal absence.
3. **SEAT-3** *(oversize)* **Lower the purchased seat count after removing users.** Freed seats do not shrink the subscription by themselves. "If all seats are currently consumed, you must first remove users before decreasing your purchased seat count." The saving arrives late: "if you downgrade your plan during a billing cycle, your downgraded pricing will apply in the next billing cycle" [10 FAQ]. The Zero Trust Free plan has a limit of 50 users, and pay-as-you-go lists at $7 per user per month [9 plans].
4. **SEAT-4** *(overscope)* **Do not spend seats on machines.** For access by a service, "you can use Access service tokens to allow access to applications without consuming seats" [10 seats].
5. **SEAT-5** *(add-on)* **Check per-seat add-ons against the policies that use them.** "Remote browser isolation is available as an add-on to Zero Trust Pay-as-you-go and Enterprise plans" [10 browser isolation]. If no policy isolates traffic, the add-on does nothing. If one does, removing it ends that protection, so ask the security owner.

Audit commands:

```sh
# Users by last login, with the seats each holds.
curl -s -H "$AUTH" "$API/accounts/$ACCOUNT_ID/access/users?per_page=100" |
  jq -r '.result[] | [.last_successful_login, .access_seat, .gateway_seat, .email] | @tsv' | sort
```

---

## Checklist for one account

1. Read the last two invoices line by line, including the lines at $0.00 (`INVOICE-1`, `INVOICE-2`).
2. List zones with their plan and status, and the account's subscriptions. Mark paid plans on zones that are not active (`ZONE-9`) and add-ons with no usage (`SIGNAL-1`).
3. For each metered product, find what its meter counts (`FRUGAL-3`) and whether a setting sends it work that does nothing: Workers in front of static assets, objects that cannot hibernate, queries that scan, logs at full sampling (`SCRIPT-1`, `STATE-1`, `STATE-3`, `SCRIPT-3`).
4. List Zero Trust users by last login, and compare the count with the seats purchased (`SEAT-1`, `SEAT-3`).
5. Find who enabled each candidate in the audit log (`SIGNAL-3`).
6. Write each finding in the report shape, with cost, evidence, owner, undo and what is lost.
7. Cancel explicitly, at least a day before the billing date, and never by removing the zone (`CANCEL-1` to `CANCEL-3`).
8. Set a budget alert, CPU limits and, where the blast radius is acceptable, spending limits (`CAP-1` to `CAP-4`).

---

## References

All pages were read on 2026-11-30. Cloudflare documentation pages show a last-updated date; most of the Billing pages were updated on 2026-11-13. Cloudflare serves each documentation page as Markdown at the same URL with `index.md` appended.

**Billing and accounts**

1. Cloudflare Billing documentation. Cited by page.
    - how billing works: https://developers.cloudflare.com/billing/understand/how-billing-works/
    - how charges accrue: https://developers.cloudflare.com/billing/understand/how-charges-accrue/
    - usage-based billing: https://developers.cloudflare.com/billing/understand/usage-based-billing/
    - optimize costs: https://developers.cloudflare.com/billing/manage/optimize-costs/
    - billable usage: https://developers.cloudflare.com/billing/manage/billable-usage/
    - budget alerts: https://developers.cloudflare.com/billing/manage/budget-alerts/
    - spending limits: https://developers.cloudflare.com/billing/manage/spend-management/
    - cancel: https://developers.cloudflare.com/billing/manage/cancel-subscription/
    - change plan: https://developers.cloudflare.com/billing/manage/change-plan/
    - billing policy: https://developers.cloudflare.com/billing/understand/billing-policy/
    - FAQ: https://developers.cloudflare.com/billing/understand/faq/
    - threshold billing: https://developers.cloudflare.com/billing/threshold-billing/
2. Cloudflare Fundamentals and Notifications documentation. Cited by page.
    - remove a domain: https://developers.cloudflare.com/fundamentals/manage-domains/remove-domain/
    - delete account: https://developers.cloudflare.com/fundamentals/user-profiles/delete-account/
    - audit logs: https://developers.cloudflare.com/fundamentals/account/account-security/audit-logs/
    - audit logs v1: https://developers.cloudflare.com/fundamentals/account/account-security/review-audit-logs/
    - notifications: https://developers.cloudflare.com/notifications/notification-available/
3. Cloudflare API reference, billing usage. Cited by endpoint version.
    - usage v2: https://developers.cloudflare.com/api/resources/billing/subresources/usage/methods/get_account_usage_v2/
    - usage v1: https://developers.cloudflare.com/api/resources/billing/subresources/usage/methods/get_account_usage_v1/

**Developer platform**

4. Workers and Pages documentation. Cited by page.
    - pricing: https://developers.cloudflare.com/workers/platform/pricing/
    - limits: https://developers.cloudflare.com/workers/platform/limits/
    - spending limits: https://developers.cloudflare.com/workers/platform/spend-management/
    - assets binding: https://developers.cloudflare.com/workers/static-assets/binding/
    - Pages routing: https://developers.cloudflare.com/pages/functions/routing/
    - Workers Logs: https://developers.cloudflare.com/workers/observability/logs/workers-logs/
    - Workers Logpush: https://developers.cloudflare.com/workers/observability/logs/logpush/
    - observability pricing: https://developers.cloudflare.com/observability/pricing/
5. Durable Objects documentation. Cited by page.
    - pricing: https://developers.cloudflare.com/durable-objects/platform/pricing/
    - lifecycle: https://developers.cloudflare.com/durable-objects/concepts/durable-object-lifecycle/
    - WebSockets: https://developers.cloudflare.com/durable-objects/best-practices/websockets/
    - spending limits: https://developers.cloudflare.com/durable-objects/platform/spend-management/
6. Workers KV, D1, Queues, Workflows, Browser Run and Containers documentation. Cited by page.
    - KV pricing: https://developers.cloudflare.com/kv/platform/pricing/
    - D1 pricing: https://developers.cloudflare.com/d1/platform/pricing/
    - D1 indexes: https://developers.cloudflare.com/d1/best-practices/use-indexes/
    - Queues pricing: https://developers.cloudflare.com/queues/platform/pricing/
    - Workflows pricing: https://developers.cloudflare.com/workflows/reference/pricing/
    - Browser Run pricing: https://developers.cloudflare.com/browser-run/pricing/
    - Containers pricing: https://developers.cloudflare.com/containers/platform/pricing/
7. R2 documentation. Cited by page.
    - pricing: https://developers.cloudflare.com/r2/pricing/
    - lifecycles: https://developers.cloudflare.com/r2/buckets/object-lifecycles/
    - storage classes: https://developers.cloudflare.com/r2/buckets/storage-classes/
    - public buckets: https://developers.cloudflare.com/r2/buckets/public-buckets/
    - limits: https://developers.cloudflare.com/r2/platform/limits/
    - metrics: https://developers.cloudflare.com/r2/platform/metrics-analytics/
    - delete buckets: https://developers.cloudflare.com/r2/buckets/delete-buckets/

**Application services and Zero Trust**

8. Argo Smart Routing, cache and Load Balancing documentation. Cited by page.
    - Argo billing: https://developers.cloudflare.com/argo-smart-routing/get-started/
    - Argo analytics: https://developers.cloudflare.com/argo-smart-routing/analytics/
    - Smart Shield: https://developers.cloudflare.com/smart-shield/get-started/
    - Tiered Cache: https://developers.cloudflare.com/cache/how-to/tiered-cache/
    - Cache Reserve: https://developers.cloudflare.com/cache/advanced-configuration/cache-reserve/
    - monitors: https://developers.cloudflare.com/load-balancing/monitors/
    - load balancer analytics: https://developers.cloudflare.com/load-balancing/reference/load-balancing-analytics/
9. Certificates, Cloudflare for SaaS, Images, Stream, Registrar and plans. Cited by page.
    - Total TLS: https://developers.cloudflare.com/ssl/edge-certificates/additional-options/total-tls/
    - SaaS quotas: https://developers.cloudflare.com/cloudflare-for-platforms/cloudflare-for-saas/quotas-and-billing/
    - Images pricing: https://developers.cloudflare.com/images/pricing/
    - Stream pricing: https://developers.cloudflare.com/stream/pricing/
    - Waiting Room: https://developers.cloudflare.com/waiting-room/plans/
    - Registrar: https://developers.cloudflare.com/registrar/account-options/renew-domains/
    - plans: https://www.cloudflare.com/plans/
10. Cloudflare One (Zero Trust) documentation. Cited by page.
    - seats: https://developers.cloudflare.com/cloudflare-one/team-and-resources/users/seat-management/
    - FAQ: https://developers.cloudflare.com/cloudflare-one/faq/getting-started-faq/
    - browser isolation: https://developers.cloudflare.com/cloudflare-one/remote-browser-isolation/

**Announcements and practitioners**

11. Cloudflare Blog. Cited by short name.
    - Workers pricing: "New Workers pricing — never pay to wait on I/O again" (2023-09-28): https://blog.cloudflare.com/workers-pricing-scale-to-zero/
    - Spend Management: "Introducing Spend Management: Spending limits and alerts for Cloudflare" (2026-11-13): https://blog.cloudflare.com/spend-management/
12. Vantage blog. Cited by short name. The prices are those of the publication dates.
    - R2 and S3: "Storage Wars: Cloudflare R2 vs Amazon S3" (2022-06-21, updated 2024-03-06): https://www.vantage.sh/blog/cloudflare-r2-aws-s3-comparison
    - R2 and GCS: "Google Cloud Storage vs Cloudflare R2: Pricing Comparison" (2024-10-20): https://www.vantage.sh/blog/gcs-vs-r2-cost
13. Corey Quinn, "The Compelling Economics of Cloudflare R2" (2021-10-06): https://www.lastweekinaws.com/blog/the-compelling-economics-of-cloudflare-r2/
14. Aaron Edwards, "The $1,200 Cloudflare Bill Hiding in My Vibe-Coded App" (2026-10-19): https://uglyrobot.dev/articles/the-1200-cloudflare-d1-bill
