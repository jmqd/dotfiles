# AWS Cost Rules

Rules for finding and removing AWS spend that buys nothing: paid add-on features that nobody reads, the same data collected twice, data kept forever, and resources left running after their consumer is gone. Each rule cites its source. Prices are list prices for US Regions as the cited page printed them on 2026-11-30; re-check a price before you rely on it. Idle thresholds are a tool's or an author's defaults, not laws.

The file goes deepest on paid add-on services that can usually be turned off or narrowed without touching a production workload: CloudTrail, CloudWatch, AWS Config and the security services. For network paths, retention, idle resources and version surcharges, it gives only the most common findings. Rightsizing and commitment discounts have finding classes (`oversize`, `rate`), but only one catalog rule, `IDLE-6`, has either.

Sibling files: [gcp-cost-rules.md](gcp-cost-rules.md) covers Google Cloud and [cloudflare-cost-rules.md](cloudflare-cost-rules.md) covers Cloudflare, with the same finding classes. The method families here (`SPEND`, `PROOF`, `CUT`) are provider-neutral, and the siblings refer to them.

## How to use this file

- **Rule IDs are stable.** Cite a rule as `TRAIL-1` or `PROOF-5` in findings, tickets and commit messages. When you add a rule, append it to its section with the next number. Never renumber existing rules. Family names differ from those in the other rule files in this directory, so an ID identifies its file.
- **Families:**
  - `SPEND`: principles
  - `HUNT`: finding candidates in the bill and the inventory
  - `PROOF`: proving that something is unused
  - `CUT`: removing it safely
  - `TRAIL`: CloudTrail
  - `WATCH`: CloudWatch metrics, logs, alarms and dashboards
  - `CONFIG`: AWS Config
  - `SECOPS`: GuardDuty, Security Hub, Macie, Inspector, Detective and Shield Advanced
  - `ROUTE`: NAT gateways, VPC endpoints, public IPv4 addresses and cross-zone traffic
  - `KEEP`: retention of objects, snapshots, images, keys and secrets
  - `IDLE`: unattached and idle resources
  - `LEGACY`: version and generation surcharges
- **Method and catalog.** `SPEND`, `HUNT`, `PROOF` and `CUT` are the method and apply to every finding. The other families are a catalog of specific findings. Each catalog rule starts with its finding class in italics.
- **A catalog rule names a candidate, not a finding.** It becomes a finding when you have a dollar figure from the bill (`HUNT`), evidence that nothing depends on it (`PROOF`) and an owner who agrees (`CUT-1`).
- **Audit commands only read.** Every command in an Audit commands block is a `describe`, `get`, `list` or `lookup` call, or generates a report. Commands that change state appear only inside rule text.
- **Security wins ties.** Rules that touch logging or detection remove second copies and unread extras. They do not remove the one complete copy of control-plane logs or baseline threat detection; see `LOG-6`, `LOG-9` and `LOG-10` in [high-level-security-rules.md](high-level-security-rules.md).

## Finding classes

Give every finding one class. The table runs from least to most risk to a running workload, which is also the order to work in.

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

The first six classes are what the FinOps Framework calls "Waste Reduction": "Removing resources and usage that were created or provisioned but are no longer needed or being used" [3 Usage]. `oversize` is its "Rightsizing" and "Scaling", and scheduling an `idle` resource is its "Workload Management" [3 Usage]. `rate` is a separate capability, because "commitment discounts are not resources" [3 Rate].

Report each finding in this shape:

```text
Finding:  <one line>
Class:    add-on | duplicate | overscope | retention | orphan | idle | path | legacy | oversize | rate
Rule:     <rule ID>
Cost:     $<n> per month, from <usage type or line item>, <period>
Evidence: <source, window, result, and what that source cannot see>
Owner:    <who agreed>
Action:   <exact change>
Undo:     <how to reverse it, or "none">
Lost:     <signal or data given up>
```

A candidate that is not yet a finding goes into the backlog as a ticket in this shape. Fields that fit on one line go in the table; the fields that need sentences follow it, each as its own paragraph. After the class, give its ticket gloss from the list below in parentheses, so a reader who has not seen this file knows what the class means. Name the real resource in the gloss where that reads better, as in `legacy (older volume type priced above the newer one; migrate)`. Keep the saving separate from current spend, and count only the run rate at the time of the change: cost growth you prevent is avoided cost, not a saving. The same shape works for the GCP and Cloudflare files.

```markdown
| Field | Value |
|---|---|
| Saving | $X/yr (confidence: measured / modelled / guess) |
| Current spend | $Y/yr |
| Risk | low / med / high |
| Customer impact | none / internal / visible |
| Reversible | yes / slowly / no |
| Effort | low / med / high |
| Changes | N changes in <repos or systems> |
| Owner | <team> |
| Sign-off | <team or none> |
| Class | <finding class> (<ticket gloss>) |
| Rule | <rule ID> |
| Cost class | COGS / R&D / G&A / unknown |

**Change:** <one or two sentences>

**Why it's OK:** <one or two sentences on why the change is safe; for a removal, why nothing needs what is removed>

**Evidence:** <links to the bill query, dashboard, logs or code>

**Verify:** watch <usage type> at net amortized cost. Baseline $A/day; expect about $B/day two days after the change.
```

Ticket glosses, one for each class:

| Class | Ticket gloss |
|---|---|
| `add-on` | optional paid feature nobody uses; turn it off |
| `duplicate` | second copy of the same data; keep one |
| `overscope` | collects more than is needed; narrow it |
| `retention` | data kept past its use; set an expiry |
| `orphan` | its consumer is gone; back up and delete |
| `idle` | running but doing no work; stop or schedule it |
| `path` | metered route when a cheaper one exists; reroute |
| `legacy` | old version or generation priced above the current one; upgrade |
| `oversize` | larger than the work needs; rightsize |
| `rate` | steady usage at on-demand rates; buy a commitment |

Order the backlog by `saving × confidence ÷ (effort × risk)`. Score confidence 1.0 for measured, 0.6 for modelled and 0.3 for a guess, and effort and risk 1, 2 or 3 for low, med and high. Cost class decides what moves: only a saving booked in cost of revenue (COGS) changes gross margin; the rest changes operating margin.

## Sources

### Primary

| Source | Author | Why it matters |
|---|---|---|
| Well-Architected Framework, cost optimization [1, 2] | AWS | The decommissioning process, retention and tagging practices, each with named anti-patterns. |
| FinOps Framework, Usage Optimization and Rate Optimization [3] | FinOps Foundation | A vendor-neutral vocabulary for kinds of saving, and the rule that a change has its own cost. |
| Last Week in AWS blog [4] | Corey Quinn | A practitioner who reads AWS bills for a living: where to look first, what is not worth chasing, and how to prove a resource is unused. |
| CloudTrail cost pages and pricing [14, 15] | AWS | Exactly which copies and event types are billed, and the billing usage type for each. |
| "Analyzing, optimizing, and reducing CloudWatch costs" and CloudWatch pricing [17, 18] | AWS | Every CloudWatch cost driver with its usage type and the documented way to reduce it. |
| AWS Config recording guidance [20, 21] | AWS | Why churn drives the bill, and a measured threshold for daily recording. |
| Security service usage and cost pages [22–27] | AWS | Billing dimension, built-in cost view and stated loss of coverage for each optional feature. |
| Trusted Advisor cost checks, Compute Optimizer idle criteria, Cost Optimization Hub [8–10] | AWS | Published numeric definitions of idle and unused. |
| IAM last accessed, CloudTrail event history, KMS key usage [11, 12, 14] | AWS | What each evidence source records, how far back, and what it cannot see. |

### Additional (best hits only)

| Source | Author | Focus |
|---|---|---|
| State of Cloud Costs (2024) [5] | Datadog | Measured prevalence across hundreds of organizations that use Datadog Cloud Cost Management: idle containers, gp2, previous generations, cross-zone transfer. |
| Cloud Cost Handbook [6] | Vantage | Per-service pricing notes. Pages date from 2021 to 2024, so use them for mechanisms, not prices. |
| AWS Thrifty mod v1.2.0 [7] | Turbot | Open-source checks with explicit default thresholds. |
| AWS Knowledge Center [16] | AWS Support | Short diagnostic articles for a rising CloudTrail, CloudWatch or Config bill. |
| AWS blog posts [20] | AWS | Worked examples: finding `GetMetricData` callers, Config for Security Hub, the public IPv4 charge. |
| VPC, S3, EBS, EKS and RDS documentation [29–34] | AWS | Charges that accrue by default, and the documented way to stop each. |

---

## 0. Principles

1. **SPEND-1** **Turn things off before you tune them.** "You will never save more money than you will by turning things off" [4 AMA]. "In the world of cloud, you are not billed for what you use. You're billed for what you forget to shut off" [4 Mailbag].
2. **SPEND-2** **Optimize cost against the outcome, not toward zero.** "The key is not to minimize costs, but to optimize them relative to your business outcomes." "When you optimize for cost, you are usually balancing against security, reliability, performance, and operational effort" [1 trade-offs].
3. **SPEND-3** **Start with the largest lines of the bill.** "Look at the big numbers first and work your way down." "You don't want to spend time optimizing something that isn't a meaningful portion of spend" [4 Mailbag].
4. **SPEND-4** **Scale the search to the saving.** "Match review effort to what an account stands to save: an account spending a few dollars a month does not warrant the same scrutiny as one spending thousands" [1 COST03-BP02]. Agree on a floor first, "setting thresholds for taking action so that time is not wasted on trivial improvements" [3 Usage]. "Don't get stuck rabbit holing here; fixating on the 72¢ a month for a snapshot you can't quite track down may not be the most efficient use of your energy" [4 Turn Off].
5. **SPEND-5** **Count the cost of the change.** Weigh the saving against "the full cost of making that change, labor hours, service disruptions, and the potential complexity of transforming how a resource or service is consumed in the process" [3 Usage]. "Automation is itself a cost" [1 COST10-BP01].
6. **SPEND-6** **A tool nominates; a person decides.** "From an API basis, it's effectively impossible to disambiguate between things that should be turned off and things that should be protected at all costs" [4 Turn Off].
7. **SPEND-7** **Give every resource an owner and an end date.** "A tracking record answers four questions about a resource: what it is for, who owns it, which environment it belongs to, and when to retire it." "Without an expiration signal, every retirement decision needs investigation, and investigation rarely happens" [1 COST03-BP01].
8. **SPEND-8** **Look where nobody looks: defaults, non-production accounts and automation.** With no retention policy, "everything defaults to indefinite retention, the most expensive option" [1 COST03-BP03]. "Unused resources accumulate in development and sandbox accounts because no automated process removes them" [1 COST10-BP01]. A named anti-pattern: "Monitoring covers manually created resources and ignores the resources that automation provisions" [1 COST03-BP01].
9. **SPEND-9** **Ask who turned it on.** A feature that is off by default was enabled by a person with a reason: "By default, trails and event data stores log management events and don't include data or Insights events" [14 management events]. A feature that is on by default may have been chosen by nobody: "When you activate GuardDuty for the first time in an account, default GuardDuty threat detection coverage, as well as available protection plan coverage, will automatically be enabled" [23 pricing]. Find the person, or record that there is none, before you remove it.
10. **SPEND-10** **Remove waste before you size a commitment, but do not wait for perfection.** A purchase recommendation will happily cover "some developer's test cluster that's still running six months after they left your company" [4 Turn Off]. A commitment outlives the usage it was bought for: "If no resource is running which matches the type of the commitment, the organization still pays for the resource" [3 Rate]. The other side: "It is important to avoid waiting for technology use to be fully optimized prior to considering rate optimizations as this will almost always lead to paying more than a balanced approach" [3 Rate].

## 1. Finding candidates

1. **HUNT-1** **Use the bill as the inventory.** "Unfortunately, AWS doesn't have an inventory service—other than the bill itself" [4 Mailbag]. Everything that costs money has a line item, in every account and Region, including resources no template describes.
2. **HUNT-2** **Break each service down by usage type, then by operation.** "Usage types are the units that each service uses to measure the usage of a specific type of resource" [8 Filtering]. The usage type names the feature that is charging, which is often enough to name the finding (see the table below). For request-priced services, group by operation as well: "See which API operations generated the most costs" [17 §Analyze CloudWatch cost and usage data with Cost Explorer].
3. **HUNT-3** **Read usage quantity only within one usage type, and use unblended cost.** Summed across types, "the results aren't meaningful because Amazon EC2 compute hours and data transfer are measured in different units (for example, hours and GB)" [8 GetCostAndUsage]. "Unblended cost is what you should be using to stay on top of your AWS usage normally" [4 AMA].
4. **HUNT-4** **Know the limits of Cost Explorer data.** "Cost Explorer refreshes your cost data at least once every 24 hours" [8 Cost Explorer]; Quinn disregards "bill data that's newer than two or three days old" [4 AMA]. History goes back 13 months [8 Cost Explorer]. One query takes at most two group-by keys [8 GetCostAndUsage]. Per-resource cost is opt-in and short: "The range must be within the last 14 days (the start date cannot be earlier than 14 days ago)" [8 GetCostAndUsageWithResources].
5. **HUNT-5** **Remember that the Cost Explorer API is itself metered.** "Each paginated API request incurs a charge of $0.01", while the console is "free of charge" [8 Cost Explorer]. For repeated or per-resource analysis, query the Cost and Usage Report with Athena: "There is no charge for using AWS Cost and Usage Reports" [17 §Analyze CloudWatch cost and usage data with AWS Cost and Usage Reports and Athena].
6. **HUNT-6** **Query from the management account, then loop over Regions for service APIs.** "Management account in an organization in AWS Organizations have access to all member accounts" [8 GetCostAndUsage]. Service APIs are regional. Macie's estimated costs "apply only to the current AWS Region" [24 cost review]. CloudWatch's guide warns: "Make sure that you don't have any alarms enabled in Regions where you're not working" [17 §Reducing alarm costs].
7. **HUNT-7** **Open the catch-all lines.** "EC2-Other is a category of AWS costs that typically causes the greatest amount of confusion for customers as it doesn't necessarily map to a single AWS service" [6 EC2-Other]. Cost Explorer's usage type groups split it: `EC2: NAT Gateway - Data Processed`, `EC2: Elastic IP - Idle Address`, `EC2: EBS - Snapshots` and `EC2: Data Transfer - Inter AZ` each isolate one finding [8 Filtering].
8. **HUNT-8** **Pull AWS's free recommendations, and note what they leave out.** Cost Optimization Hub "makes recommendations on resource rightsizing, idle resource deletion, Savings Plans, and Reserved Instances" [8 Cost Optimization Hub]. "These recommendations are saved in the US East (N. Virginia) Region", and the idle findings need a second opt-in: "For Cost Optimization Hub to import recommendations from AWS Compute Optimizer, you need to opt in to Compute Optimizer" [8 COH setup]. It does not double count: "an EC2 instance can either be deleted or rightsized, but not both" [8 COH savings]. "There is no additional charge for AWS Compute Optimizer"; only the longer lookback is paid, at "$0.0003360215 per resource per hour" [10 pricing]. Both tools cover compute, storage, databases and NAT gateways. Neither reports on CloudTrail, CloudWatch, AWS Config or the security services, so find the candidates in sections 4 to 7 through usage types.
9. **HUNT-9** **Treat Trusted Advisor as a list of candidates.** It needs a paid plan: "AWS Trusted Advisor checks are available to customers with an AWS Business Support+, AWS Enterprise Support, or AWS Unified Operations plan" [9 plans]. Its coverage has holes: the idle load balancer check "currently only checks for Classic Load Balancer type within ELB service" [9 Idle Load Balancers]. Its savings are list-price estimates: "Actual savings will vary if you are using Reserved Instances or Spot Instances, or if the instance is not running for a full day" [9 Low utilization Amazon EC2 instances]. Quinn's view: "The Trusted Advisor recommendations remain sketchy and self-contradictory at best, though some of their cost checks can now route through Compute Optimizer" [4 2025].
10. **HUNT-10** **Use tags to find owners, without waiting for full coverage.** "Without tagging, spend collapses into service-and-account totals that no team can act on." "Activation isn't retroactive, so activate tag keys early." "Some resources can't be tagged, such as data transfer charges, certain marketplace and support line items, and some managed service costs" [1 COST02-BP01]. Full coverage is not required: "We've gotten to 80 or 90% coverage for tags, and the rest is going to slush" [4 Mailbag].
11. **HUNT-11** **Let new waste announce itself.** "The Cost Anomaly Detector has gotten very good at flagging sudden changes in spend patterns. It is free" [4 2025].

Usage types that name a finding. Each appears in the bill with a Region prefix.

| Service | Usage type contains | It is charging for | Rule |
|---|---|---|---|
| CloudTrail [14 Cost Explorer] | `PaidEventsRecorded` | Additional copies of management events | `TRAIL-1` |
| | `DataEventsRecorded` | Data events | `TRAIL-6` |
| | `InsightsEvents` | Insights analysis | `TRAIL-4` |
| | `Ingestion-Bytes` | CloudTrail Lake ingestion | `TRAIL-11` |
| CloudWatch [17] | `DataProcessing-Bytes` | Log ingestion | `WATCH-2` |
| | `TimedStorage-ByteHrs` | Log storage | `WATCH-1` |
| | `VendedLog-Bytes` | Logs that AWS services publish for you | `WATCH-3` |
| | `MetricMonitorUsage` | Custom metrics and detailed monitoring | `WATCH-6`, `WATCH-7` |
| | `GMD-Metrics` | `GetMetricData` calls | `WATCH-8` |
| | `AlarmMonitorUsage`, `DashboardsUsageHour` | Alarms and dashboards | `WATCH-9`, `WATCH-10` |
| | `DataScanned-Bytes` | Logs Insights queries | `WATCH-12` |
| AWS Config [20 Control Tower] | `ConfigurationItemRecorded` | Configuration items | `CONFIG-1` |

Audit commands:

```sh
# The last full month. The end date is exclusive.
START=2026-10-01 END=2026-11-01

# Cost by service, largest first.
aws ce get-cost-and-usage --time-period Start=$START,End=$END \
  --granularity MONTHLY --metrics UnblendedCost \
  --group-by Type=DIMENSION,Key=SERVICE \
  --query 'ResultsByTime[0].Groups[].[Metrics.UnblendedCost.Amount, Keys[0]]' \
  --output text | sort -rn | head -25

# One service by usage type and operation. Copy the service name from the output above.
aws ce get-cost-and-usage --time-period Start=$START,End=$END \
  --granularity MONTHLY --metrics UnblendedCost \
  --filter "{\"Dimensions\":{\"Key\":\"SERVICE\",\"Values\":[\"$SERVICE\"]}}" \
  --group-by Type=DIMENSION,Key=USAGE_TYPE Type=DIMENSION,Key=OPERATION \
  --query 'ResultsByTime[0].Groups[].[Metrics.UnblendedCost.Amount, Keys[0], Keys[1]]' \
  --output text | sort -rn | head -25

# The same service by account: replace the group-by with
#   --group-by Type=DIMENSION,Key=LINKED_ACCOUNT Type=DIMENSION,Key=USAGE_TYPE

# AWS's own idle and rightsizing findings.
aws cost-optimization-hub list-recommendations --region us-east-1 \
  --query 'items[].[estimatedMonthlySavings, actionType, currentResourceType, resourceId]' \
  --output text | sort -rn
aws compute-optimizer get-idle-recommendations \
  --query 'idleRecommendations[].[resourceType, resourceId, finding]' --output text
```

## 2. Proving that something is unused

1. **PROOF-1** **Look for zero throughput over a window longer than the workload's cycle.** Watch for the point "when workload requests or outputs drop to zero, indicating the workload resources are no longer used". "Incorporate a time factor if the workload periodically drops to zero under normal conditions" [2 COST04-BP01]. "Examine usage patterns carefully for longer-cycle periods of high utilization (e.g. higher utilization at month-end or during quarterly busy periods)" [3 Usage].
2. **PROOF-2** **Write down what your evidence source cannot see.** "You should not make permissions decisions based solely on the absence of tracking information" [11 view]. The same holds for deleting things.

   | Source | Shows | Window | Cannot see |
   |---|---|---|---|
   | CloudTrail event history [14 event history] | Management API calls in one account and Region | 90 days | Data events such as object reads and function invocations |
   | IAM last accessed [11] | When a principal last tried to use a service | 400 days | Data-plane actions; access granted by resource-based policies; anonymous access |
   | KMS key last usage [12 past usage] | The last successful cryptographic operation | Since tracking began | Use that does not call KMS; rare use such as attaching an encrypted volume |
   | Secrets Manager `LastAccessedDate` [13 DescribeSecret] | The last retrieval in one Region | Not stated | Retrieval in other Regions |
   | CloudWatch service metrics [29 NAT metrics][30 ALB] | Connections, requests and bytes | Not stated | Requests rejected before they are counted |
   | Cost Explorer [8 Cost Explorer] | What was billed | 13 months; 14 days per resource | Who used it, and anything free |

3. **PROOF-3** **Read a missing datapoint as zero only where the service says so.** "If there are no requests flowing through the load balancer or no data for a metric, the metric is not reported" [30 ALB]. A NAT gateway reports an explicit zero for its connection count: "A value of zero indicates that there are no active connections through the NAT gateway" [29 NAT metrics].
4. **PROOF-4** **Use CloudTrail event history to see who calls a service, within its limits.** "The event history provides a viewable, searchable, downloadable, and immutable record of the past 90 days of management events in an AWS Region." "There are no CloudTrail charges for viewing the event history." The limits: "An event history search is limited to a single AWS account, only returns events from a single AWS Region, and cannot query multiple attributes." "It does not show data events, Insights events, or network activity events" [14 event history]. "The rate of lookup requests is limited to two per second, per account, per Region" [14 LookupEvents]. For a longer window or for data events, query the trail's own log files.
5. **PROOF-5** **For a monitoring or security add-on, prove that nobody consumes its output.** The feature works whether or not anyone looks, so traffic through it proves nothing. Check three things. First, who called the service's read APIs in the last 90 days, apart from the service's own roles (`PROOF-4`). Second, whether automation is wired to it. To act on GuardDuty findings "you must create an EventBridge rule and a target for GuardDuty" [23 EventBridge]. Security Hub "sends findings as events to EventBridge in near-real time" [22 EventBridge]. For a log group, look at subscription filters, metric filters and `DescribeQueries`: "Returns a list of CloudWatch Logs Insights queries that are scheduled, running, or have been run recently in this account" [19 DescribeQueries]. Third, whether the owner can name the person who would see an alert (`SPEND-9`). A detector that rarely fires is not unused. A detector whose output goes nowhere is.
6. **PROOF-6** **Use IAM last-accessed data to ask whether anyone still uses a service at all.** "The tracking period for services is for the last 400 days" [11 view]. Read it with three caveats. It counts failures: "The service last accessed data includes all attempts to access an AWS API, not just the successful attempts." It skips the data plane: "Action last accessed information is not available for any data plane event." It reflects identity-based policies only: "The excluded policy types include resource-based policies, access control lists, AWS Organizations SCPs, IAM permissions boundaries, and session policies" [11].
7. **PROOF-7** **Treat CloudTrail as the authority and the convenience views as summaries.** "Refer to your CloudTrail logs as the authoritative source for information about all API calls and whether they were successful or denied access" [11]. For keys, "AWS CloudTrail remains the authoritative source for all API calls made to your key" [12 past usage].
8. **PROOF-8** **Do not let the proof cost more than the waste.** "Data events are not logged automatically by trails and event data stores. Logging data events incurs additional costs" [17 §API requests]. If you enable them for an investigation, clean up afterwards: "Once the analysis is completed, the trail can be deleted to avoid ongoing charges" [20 GetMetricData]. Log queries are metered too: "Large, unbounded queries can result in unexpectedly high costs" [12 past usage].
9. **PROOF-9** **When the data cannot settle it, restrict access and wait.** "One way that I've found to overcome the incredibly obvious problems with just shutting things off is to restrict access to the resource in question. Be sure to get the instance's IAM role restricted, too!" "If you can leave an instance up for a week or four without anyone connecting to it and no one raising hell, it's a reasonable guess that it can be turned off" [4 Turn Off]. "Restricting access before deletion lets you confirm nothing breaks while retaining the ability to restore the resource" [1 COST03-BP02].
10. **PROOF-10** **Rule out standby roles before calling a resource idle.** Compute Optimizer's own advice for an idle NAT gateway: "Verify whether you need this NAT Gateway. Check if it's part of a disaster recovery setup or serves as a backup in your network architecture" [10 idle]. A key can look unused for the same reason: "the Amazon EC2 service calls AWS KMS to decrypt the data key for an encrypted Amazon EBS volume only when the volume is attached to an instance" [12 past usage].
11. **PROOF-11** **State the criterion and the window in the finding.** Tools disagree about what idle means (see the table in section 10), so "idle" without a threshold is not evidence.

Audit commands:

```sh
# Who called a service's API in the last 90 days? One account, one Region, management events only.
aws cloudtrail lookup-events --max-items 500 \
  --lookup-attributes AttributeKey=EventSource,AttributeValue=detective.amazonaws.com \
  --query 'Events[].[EventTime, Username, EventName]' --output text

# When was each service last used by any principal in an account? Up to 400 days.
# Run from the Organizations management account. ENTITY_PATH is o-.../r-.../<account id>.
JOB=$(aws iam generate-organizations-access-report --entity-path "$ENTITY_PATH" \
  --query JobId --output text)
aws iam get-organizations-access-report --job-id "$JOB" \
  --sort-key LAST_AUTHENTICATED_TIME_DESCENDING \
  --query 'AccessDetails[].[LastAuthenticatedTime, ServiceNamespace]' --output text

# Is any automation wired to a service's findings?
aws events list-rules \
  --query "Rules[?contains(EventPattern || '', 'aws.guardduty')].[Name, State]" --output text

# Does anything read this log group?
aws logs describe-subscription-filters --log-group-name "$LOG_GROUP" \
  --query 'subscriptionFilters[].destinationArn'
aws logs describe-metric-filters --log-group-name "$LOG_GROUP" \
  --query 'metricFilters[].filterName'
aws logs describe-queries --log-group-name "$LOG_GROUP" \
  --query 'queries[].[createTime, status]'

# Bytes through one NAT gateway per day. Swap the namespace, metric and dimension for other resources.
aws cloudwatch get-metric-statistics --namespace AWS/NATGateway \
  --metric-name BytesOutToDestination --dimensions Name=NatGatewayId,Value="$NAT_ID" \
  --start-time "${START}T00:00:00Z" --end-time "${END}T00:00:00Z" \
  --period 86400 --statistics Sum --query 'Datapoints[].[Timestamp, Sum]' --output text | sort
```

## 3. Removing it safely

1. **CUT-1** **Follow the sequence: confirm, record, back up, restrict, remove.** "The process confirms the resource is unused, records the metadata needed to recreate it, backs up data where required, restricts access for a cooling-off period, and only then removes the resource" [1 COST03-BP02]. Get the owner's agreement before the first step that changes anything.
2. **CUT-2** **Choose the reversible form of each action.** Disable before you delete, and stop before you terminate. Snapshot a volume first: "Consider creating a snapshot and deleting the volume to reduce costs" [9 Underutilized Amazon EBS volumes]. Use the service's own waiting period: "AWS KMS requires you to set a waiting period of 7 – 30 days" [12 deleting], and "Secrets Manager requires a recovery window of at least 7 days before deleting the secret" [13 DescribeSecret]. Infrastructure as code helps: "a resource defined in a template can be recreated if the decision proves wrong" [1 COST03-BP02].
3. **CUT-3** **Know which changes cannot be undone.** "After a KMS key is deleted, you can no longer decrypt the data that was encrypted under that KMS key, which means that data becomes unrecoverable" [12 deleting]. "An account-level retention policy replaces the retention period set on a log group, including when the log group's own retention period is longer" [19 retention]. Macie's automated discovery results outlive a disable only briefly: "If you don't re-enable it within 30 days, Macie permanently deletes this data and information" [24 disable]. "When you deactivate a scan type, you lose access to any findings the scan type produced" [25 deactivate]. For retained data in general, "if you delete it too early you can fall out of compliance or lose the copy you needed to recover from" [1 COST03-BP03].
4. **CUT-4** **Remove dependents and leftovers with the resource.** "Resources depend on one another, so deleting a resource that another component still references can break a workload" [1 COST03-BP01]. Leftovers keep billing after their parent is gone. Trail logs: "Be aware that log files that were already delivered to the S3 bucket will not be deleted" [20 event selectors]. Alarms: "If you delete a resource, but not the metric alarms that the resource emits, the alarms still exist" [17 §Reducing alarm costs]. Volumes: developers delete an instance and "assume that the EBS volume is destroyed accordingly" [6 EBS]. Endpoints: "GuardDuty doesn't delete the VPC endpoint" [23 Runtime cleanup].
5. **CUT-5** **Check that the action actually stops the charge.** "Stopping the DB instance removes some of the costs for it, but does not remove storage costs" [9 Amazon RDS idle DB instances], and a stopped RDS instance stays stopped only "for up to 7 days" [10 idle]. "To avoid charges on a misconfigured trail, you need to delete the trail" [14 log files]. "Deleting a snapshot might not reduce your organization's data storage costs" [32 delete snapshot]. Removing protection from a resource does not end a subscription: in AWS's own example, "you will pay the AWS Shield Advanced monthly fee of $3,000" all the same [27]. Some deletions cost money: "Deleting an object from Amazon Glacier storage classes before it meets the minimum duration incurs a prorated early deletion fee" [1 COST03-BP02].
6. **CUT-6** **State what is given up, in the service's own words.** The security service documentation says what each disable removes; quote it in the finding. Security Hub ranks its own cost strategies this way: "Options without security tradeoffs are listed first" [22 usage]. AWS's guidance on spending for security: "Not all security services will be equally critical to your infrastructure, so focus your budget on the areas that will have the most significant impact on reducing risk and ensuring compliance" [28].
7. **CUT-7** **Confirm the saving in the bill after the lag.** "After applying any strategy, changes typically take 24 to 48 hours to reflect in your billing" [22 usage]. Trusted Advisor results lag too: "It might take a few hours for changes to appear" [9 Idle Load Balancers]. Then rerun the usage-type query from `HUNT-2` and compare.
8. **CUT-8** **Stop it from coming back.** Fix the template, module or organization setting that created the waste. Organization defaults re-create it in every new account: "By default, automated sensitive data discovery is enabled automatically for all new and existing accounts in an organization" [24 configure]. "Tag coverage decays without governance" [1 COST02-BP01]. "When you inherit a system, audit its retention configuration within the first 30 days" [1 COST03-BP03].

## 4. CloudTrail

One copy of management events per Region is free. Every other copy, and every data event, Insights analysis and CloudWatch Logs delivery, is metered. US list prices: "$2.00 per 100,000 management events delivered" for additional copies, "$0.10 per 100,000 data events delivered", and for Insights "$0.35 per 100,000 events analyzed per insight type" [15].

1. **TRAIL-1** *(duplicate)* **Deliver management events once per Region.** "The first copy of management events within each region is delivered free of charge" [14 trail costs]. "Unexpected CloudTrail cost increases usually happen because multiple trails in the same AWS Region record the same management events" [16 CloudTrail increase]. The bill shows it as the `PaidEventsRecorded` usage type: "The charge for additional copies of management events delivered to an AWS Region" [14 Cost Explorer]. An extra management trail is "usually configured by accident" [4 Prime Day].
2. **TRAIL-2** *(duplicate)* **Look for the three usual overlaps.** Organization trail plus member trail: "Because Organizations creates a trail in each member account, an individual member account that creates an additional trail to collect the same management events as the Organizations trail is collecting a second copy of events. The account is charged for the second copy." Multi-Region plus single-Region: "if your account has a multi-Region trail and an additional single-Region trail, the single-Region trail will incur charges because the multi-Region trail is already logging events in each Region" [14 trail costs]. Console-created trails: "All trails created using the CloudTrail console are multi-Region trails" [14 security], so a second one duplicates the first in every Region.
3. **TRAIL-3** *(duplicate)* **Keep one multi-Region trail for management events, and turn them off on the others.** "Keep one trail for management event logs (which is free), and turn off management event recording on other trails" [16 CloudTrail compliance]. Keep the complete one: "To obtain a complete record of events taken by an IAM identity, or service in your AWS account, create a multi-Region trail" [14 security]. Shrinking it has a cost: "If you turn on single-Region logging for your home Region only, then you can't view logs for global services that are available in the us-east-1 Region" [16 CloudTrail compliance].
4. **TRAIL-4** *(add-on)* **Turn off Insights unless someone acts on Insights events.** Insights is off by default (`SPEND-9`), so someone enabled it. "You incur charges based on the number of management and data events analyzed for the enabled Insights types" [14 Insights costs]. For evidence, list the Insights events of the last 90 days and ask who responded to any of them (`PROOF-5`). Turn it off "by passing an empty list of Insights types" [14 PutInsightSelectors]: `aws cloudtrail put-insight-selectors --trail-name "$TRAIL" --insight-selectors '[]'`. You lose anomaly events on API call rate and error rate. The underlying events are still recorded.
5. **TRAIL-5** *(add-on)* **If Insights stays on, enable one type in one place.** With both types enabled, "CloudTrail will analyze the write-only management events twice, once for calculating the API call rate and again for determining the API error rate." Insights on a trail and on a CloudTrail Lake event data store are billed apart: "You will incur separate Insights charges for both trails and event data stores, and separate data events Insights for trails" [14 Insights costs].
6. **TRAIL-6** *(overscope)* **Scope data events to the resources and operations you investigate.** "For data events, all deliveries incur CloudTrail costs, including the first" [14 trail costs]. "Data events are often high-volume activities." The console's default is everything: "By default, data events are logged for all current and future S3 buckets." The fix: "You can use advanced event selectors to create fine-grained selectors, which help you control costs by only logging the specific events of interest for your use cases" [14 data events]. "Review and remove unnecessary resource monitors, such as Amazon Simple Storage Service (Amazon S3) buckets or AWS Lambda functions that aren't production critical" [16 CloudTrail compliance]. One trap when you switch: "If you apply advanced event selectors to a trail, any existing basic event selectors are overwritten" [14 data events].
7. **TRAIL-7** *(overscope)* **Remove data events that were switched on for one investigation.** "If you're trying to grasp what's going on at scale, this isn't going to be a small number if you forget to turn it off after your analysis is complete" [4 AMA]. Shared buckets double the charge: when two accounts both log data events for the same object, "CloudTrail charges for two copies of the data event" [14 data events].
8. **TRAIL-8** *(overscope)* **Do not let a trail log its own deliveries.** "If your trail is configured to log Amazon S3 data events, this delivery operation is recorded as an event, which is then delivered to your bucket, generating another event, and so on." Turning recursive logging off costs nothing else: "This setting only suppresses events where CloudTrail is the invoking service. All other events are delivered as expected" [14 recursive logging].
9. **TRAIL-9** *(overscope)* **On any paid copy, exclude high-volume KMS and RDS Data API events or log them write-only.** "Because AWS KMS events are treated as management events, and there can be a high volume of them, they can have a substantial impact on your CloudTrail bill if you have more than one trail that captures management events." Encrypt, decrypt and generate-data-key calls "typically generate a large volume (more than 99%) of events", while the key-management events that matter for security "typically account for less than 0.5% of AWS KMS event volume" [14 management events]. "Turn off high-volume services such as AWS Key Management Service (AWS KMS) and Amazon Relational Database Service (Amazon RDS) if they aren't essential for your compliance needs" [16 CloudTrail compliance]. The paid copies are second trails, CloudWatch Logs delivery and CloudTrail Lake. You lose the record of who decrypted what on that copy. For S3 SSE-KMS traffic, `KEEP-7` cuts this volume at its source.
10. **TRAIL-10** *(duplicate)* **Do not pay twice to copy the trail into CloudWatch Logs.** "When you send CloudTrail Logs directly to CloudWatch logs, you incur two charges, cost to Deliver CloudTrail Logs and the cost to ingest these log into CloudWatch logs." The delivery side alone is "$0.25/GB of events delivered to a CloudWatch Logs group" [15]. Check what reads the log group (`PROOF-5`). If it exists only to feed metric-filter alarms, Security Hub's own guidance applies: "If you prefer to use Amazon GuardDuty for anomaly detection instead of Amazon CloudWatch alarms, you can disable the following controls, which focus on CloudWatch alarms" [22 controls to disable]. "You can stop sending AWS CloudTrail events to Amazon CloudWatch Logs by updating a trail to disable CloudWatch Logs settings" [14 stop CloudWatch Logs].
11. **TRAIL-11** *(duplicate)* **Send the same events to a trail or to CloudTrail Lake, not both.** "Use either CloudTrail Lake or an organization trail to avoid duplicate logs" [16 CloudTrail compliance]. Lake ingestion is priced by size: "CloudTrail management, data, and network activity events: $0.75/GB". Importing old trail logs is billed on uncompressed size: "The unzipped data could be greater than the actual S3 storage (typically 5-10 times)" [15].
12. **TRAIL-12** *(orphan)* **Delete trails that cannot deliver.** "If you misconfigure your trail (for example, the S3 bucket is unreachable), CloudTrail will attempt to redeliver the log files to your S3 bucket for 30 days, and these attempted-to-deliver events will be subject to standard CloudTrail charges" [14 log files]. `get-trail-status` shows the last delivery error.
13. **TRAIL-13** *(retention)* **Give the trail's bucket a lifecycle rule that matches your audit period.** Trail pricing excludes storage: "You will also incur charges for S3 storage and analysis, which are not yet included in this pricing calculation" [15]. Set the period with the security owner (`LOG-10`).
14. **TRAIL-14** *(overscope)* **Watch for new event types added to what you already log.** "Starting December 21, 2026, AWS CloudTrail will deliver two new types of Amazon S3 data events to trails that already log S3 data events: S3 Lifecycle events and S3 authentication failure events", and "they are billed at standard CloudTrail data event rates" [14 data events]. Review data event selectors when a service announces new event types.

Audit commands:

```sh
# Every trail visible in this Region, including organization trails and other Regions' multi-Region trails.
aws cloudtrail describe-trails --output text --query 'trailList[].[Name, HomeRegion,
  IsMultiRegionTrail, IsOrganizationTrail, HasInsightSelectors, HasCustomEventSelectors,
  CloudWatchLogsLogGroupArn]'

# For each trail: what it records, whether Insights is on, whether it delivers.
aws cloudtrail get-event-selectors --trail-name "$TRAIL"
aws cloudtrail get-insight-selectors --trail-name "$TRAIL"   # InsightNotEnabledException: off
aws cloudtrail get-trail-status --name "$TRAIL" --query '[IsLogging, LatestDeliveryError]'
aws cloudtrail list-event-data-stores --query 'EventDataStores[].[Name, Status]' --output text

# Insights events from the last 90 days.
aws cloudtrail lookup-events --event-category insight --max-items 200 \
  --query 'Events[].[EventTime, EventName]' --output text
```

## 5. CloudWatch

Other services often drive CloudWatch charges: "Users are sometimes surprised when they spin up a number of unrelated services which they accounted for during planning, but are then greeted with an accompanying spike in CloudWatch costs that they didn't account for" [6 CloudWatch]. Start from the usage types in section 1.

1. **WATCH-1** *(retention)* **Set a retention period on every log group.** "By default, log data is stored in CloudWatch Logs indefinitely" [19 retention]. It is "an area of unbounded growth that's usually small enough to go overlooked" [4 Margins]. Billing stops at expiry, not at deletion: "After they are marked for deletion, they do not add to your archival storage costs anymore, even if they are not actually deleted until later." An account-level policy sets it everywhere, so preview it: "Use a dry run to see which log groups would have a shorter retention period before you create or update a policy" [19 retention]. See `CUT-3`.
2. **WATCH-2** *(overscope)* **Cut ingestion first; per GB it costs about 17 months of storage.** "CloudWatch Logs charges 50¢ per GB ingested into the system (and then 3¢ per month to store it)" [4 Margins]; the pricing page's examples still use those rates [18]. "Log only the events that bring your business value and choose an efficient log syntax. A verbose log syntax drives volume and thus cost" [17 §Optimizing and reducing costs of CloudWatch Logs]. Look for one group behind a jump: "Sudden increases in the CloudWatch Logs billed amount might result from an increase in ingested or storage data in a particular log group" [16 Logs bill]. Rank log groups by the `IncomingBytes` metric.
3. **WATCH-3** *(path)* **Send vended logs that nobody queries to S3.** "To reduce costs for vended logs, consider your use case, and then determine whether your logs should be sent to CloudWatch or Amazon S3." What you give up by leaving CloudWatch Logs: "If you want to use metric filters, subscription filters, CloudWatch Logs Insights, and Contributor Insights, send vended logs to CloudWatch." For audit copies: "Alternatively, if you're working with VPC Flow Logs and using them for auditing and compliance purposes, send vended logs to Amazon S3." S3 delivery is cheaper, not free: "vended logs generate costs for delivery to Amazon S3 and Firehose" [17 §Optimizing and reducing costs of CloudWatch Logs].
4. **WATCH-4** *(overscope)* **Narrow VPC Flow Logs, and turn off the ones kept only for troubleshooting.** "If you don't require the VPC Flow Logs continuously, then turn off the feature and only turn the feature on when you troubleshoot issues" [16 Vended logs]. To narrow them, "you can filter on whether you want to log accepted, rejected, or all traffic" [6 VPC Flow Logs]. Flow logs are also a baseline source for security investigations (`LOG-9`), so agree the scope with the security owner.
5. **WATCH-5** *(overscope)* **Use the cheaper log class for logs you only search after the fact.** "For charges, the Standard and Essentials (formerly Infrequent Access) log classes differ in ingestion costs only. Storage charges and CloudWatch Logs Insights charges are the same in each log class." The cheaper class has no metric filters, subscription filters or Live Tail, and the choice is permanent: "After a log group is created, its log class can't be changed" [19 log classes].
6. **WATCH-6** *(add-on)* **Turn off detailed monitoring where nothing uses one-minute metrics.** "Detailed monitoring generates costs by the number of metrics that are sent to CloudWatch. To reduce costs, only enable detailed monitoring when necessary" [17 §Detailed monitoring]. "Turn off detailed monitoring for instances, Auto Scaling group launch configurations, and API gateways" [16 CloudWatch charges]. The price per instance: "if an EC2 instance publishes 12 additional metrics with EC2 Detailed Monitoring, it would incur a charge of up to $3.60 per month for that instance at the highest price tier" [18]. For evidence, check whether any alarm or scaling policy on those metrics uses a period under five minutes.
7. **WATCH-7** *(overscope)* **Keep high-cardinality dimensions out of custom metrics.** "CloudWatch treats each unique combination of dimensions as a separate metric, even if the metrics have the same metric name" [18]. With the embedded metric format, "avoid creating metrics based on high-cardinality dimensions" [17 §Embedded metrics]. A metric bills only while it is published: "They're metered only when they're sent to CloudWatch" [17 §Custom metrics], so stopping the publisher stops the charge.
8. **WATCH-8** *(path)* **Stop third-party tools from polling every metric.** "Third-party monitoring tools often increase costs when they frequently pull data to generate insights" [17 §GetMetricData]. The free tier is "1 Million API requests (not including GetMetricData, GetInsightRuleReport and GetMetricWidgetImage: these 3 operations are always charged)" [18]. It adds up: one team found "the CloudWatch bill was larger than the DataDog bill that was hitting the CloudWatch API" [4 Mailbag]. "Limit the namespaces and metrics retrieved. Only retrieve metrics that are actively being monitored on dashboards or used for alerting." "Only retrieve metrics from regions with active workflows" [20 GetMetricData]. Or change the path: metric streams "push data in near real time to third parties at a lower cost" [17 §GetMetricData].
9. **WATCH-9** *(orphan)* **Delete alarms whose resource is gone.** "The best way to reduce costs is to remove all unnecessary or unused alarms. For example, you can delete alarms that evaluate metrics emitted by AWS resources that no longer exist." Alarms bill for existing, in any state: "You incur costs for your alarms only while your alarms exist" [17 §Reducing alarm costs]. Orphans usually sit in `INSUFFICIENT_DATA`. Duplicates cost too: "if you create multiple alarms on a single metric, then you incur charges for each alarm" [16 CloudWatch charges].
10. **WATCH-10** *(orphan)* **Delete dashboards nobody opens.** "Dashboard costs are prorated: you incur dashboard costs by the hour for as long as your custom dashboard exists." The free tier is "3 Custom Dashboards referencing up to 50 metrics each per month." A dashboard with log widgets also pays per view: "When your dashboard loads data from a logs query, you incur charges for the execution of the query" [18].
11. **WATCH-11** *(add-on)* **Review each paid observability feature on its own line.** Container Insights: "To reduce charges, turn off enhanced observability on your Amazon Elastic Container Service (Amazon ECS) or Amazon EKS clusters." Contributor Insights: "If you exceed one Contributor Insights rule each month or more than one million log events match the rule each month, then you incur charges." Synthetics: "CloudWatch Synthetics incurs charges when you exceed 100 canary runs each month" [16 CloudWatch charges]. Metric streams: "You also can stop or pause any metric stream that you're not using" [17 §CloudWatch metric streams]. Apply `PROOF-5` to each.
12. **WATCH-12** *(overscope)* **Bound Logs Insights queries.** "To reduce the charges that Logs Insights incurs, set your queries to run with shorter timeframes so that CloudWatch scans less data" [16 CloudWatch charges]. Look for scheduled queries and dashboard widgets that rescan a long window on every refresh.

Audit commands:

```sh
# Log groups with no retention, largest first.
aws logs describe-log-groups --query 'logGroups[?!retentionInDays].[storedBytes, logGroupName]' \
  --output text | sort -rn | head -25

# Bytes ingested by one log group over the period.
aws cloudwatch get-metric-statistics --namespace AWS/Logs --metric-name IncomingBytes \
  --dimensions Name=LogGroupName,Value="$LOG_GROUP" \
  --start-time "${START}T00:00:00Z" --end-time "${END}T00:00:00Z" \
  --period 86400 --statistics Sum --query 'sum(Datapoints[].Sum)'

# Alarms with no data, dashboards, Contributor Insights rules, metric streams, canaries.
aws cloudwatch describe-alarms --state-value INSUFFICIENT_DATA \
  --query 'MetricAlarms[].[AlarmName, Namespace, MetricName]' --output text
aws cloudwatch list-dashboards --query 'DashboardEntries[].[DashboardName, LastModified]' --output text
aws cloudwatch describe-insight-rules --query 'InsightRules[].[Name, State]' --output text
aws cloudwatch list-metric-streams --query 'Entries[].[Name, State]' --output text
aws synthetics describe-canaries --query 'Canaries[].[Name, Status.State, Schedule.Expression]' --output text

# Instances with detailed monitoring. Flow logs and where they go.
aws ec2 describe-instances --filters Name=monitoring-state,Values=enabled \
  --query 'Reservations[].Instances[].InstanceId' --output text
aws ec2 describe-flow-logs \
  --query 'FlowLogs[].[FlowLogId, ResourceId, TrafficType, LogDestinationType]' --output text
```

## 6. AWS Config

"With AWS Config, you are charged based on the number of configuration items recorded, the number of active AWS Config rule evaluations, and the number of conformance pack evaluations in your account" [21 pricing]. "At the time of publishing, the cost of continuous recording is $0.003 per CI delivered, and periodic recording is $0.012 per CI delivered" [20 Config frequency].

1. **CONFIG-1** *(overscope)* **Find the resource types that generate the configuration items.** Cost follows churn, not resource count: "A configuration item is recorded when a monitored resource changes" [6 Config]. Relationships multiply it: "This means one change can create multiple CIs in related resources" [20 Config frequency]. The `ConfigurationItemsRecorded` metric in the `AWS/Config` namespace counts them: "The number of configuration items recorded for each resource type or all resource types" [21 dashboard].
2. **CONFIG-2** *(overscope)* **Exclude high-churn types you do not audit, or move ephemeral workloads out.** "If you are running ephemeral workloads, you may see increased activity from AWS Config as it records configuration changes associated with creating and deleting these temporary resources." Either "set up the customer managed configuration recorder to exclude these resource types from being recorded, or run these types of workloads in a separate account with AWS Config turned off". An excluded type still gets free creation and deletion records, and nothing more: "The details page for a non-recorded resource provides null values for most configuration details, and it does not provide information about relationships and configuration changes" [21 recording]. History stays: "If you choose to stop recording for a resource type, the configuration items that were already recorded will remain unchanged" [21 CLI].
3. **CONFIG-3** *(overscope)* **Check what depends on a type before you exclude it.** "AWS Firewall Manager, AWS Backup, AWS Control Tower, AWS Marketplace, and AWS Trusted Advisor require AWS Config recording." The gap can be large: "By default, AWS Config enables recording for more than 300 resource types in your account. Today, Security Hub has controls that cover approximately 60 of those resource types." But partial recording fails a control: "If you don't enable the recording of all resources in AWS Config, the Security Hub control, Config.1 AWS Config should be enabled, will fail" [20 Config for Security Hub]. Excluding a type that a control evaluates leaves stale findings: "Security Hub CSPM retains the control findings that were generated before you disabled recording, even though the control isn't evaluating new or updated resources" [22 Config setup]. Do not edit a Control Tower recorder by hand: "we don't recommend directly updating the AWS Control Tower managed resources, such as AWS Config, in individual accounts" [20 Control Tower].
4. **CONFIG-4** *(duplicate)* **Record global IAM resource types in one Region.** "To prevent duplicate configuration items (CIs), you should consider only recording the global IAM resource types one time in one of the supported Regions" [21 recording]. "To conserve costs, we recommend recording global resources in a single Region only" [22 Config setup].
5. **CONFIG-5** *(duplicate)* **Run rules on global resources in one Region too.** Recording in one Region is not enough: "periodic rules that report compliance on the global IAM resource type will run evaluations in all Regions where the periodic rule is added, even if you have not enabled the recording of the global IAM resource type in the Region where the periodic rule was added" [21 recording]. `SECOPS-5` is the same finding for Security Hub controls.
6. **CONFIG-6** *(overscope)* **Switch a type to daily recording only after measuring it.** A periodic item costs four times a continuous one, so daily recording saves money only where it collapses many changes into one. "The goal of the analysis is to find resource types with more than 4 daily CIs in continuous recording and greater than 75% reduction in total CIs generated in periodic recording." In AWS's own test, one scenario "resulted in an overall AWS Config cost increase due to NetworkInterface and Volume". Keep continuous recording where timing matters: "Real-time compliance monitoring and security incident response typically require continuous recording" [20 Config frequency]. "AWS Firewall Manager depends on continuous recording to monitor your resources" [21 recording]. Daily recording "can delay the generation of Security Hub CSPM findings for change-triggered controls until a 24–hour period is complete" [22 Config setup].
7. **CONFIG-7** *(overscope)* **Stop recording `AWS::Config::ResourceCompliance` if only Security Hub uses the recorder.** "If you use the AWS Config configuration recorder only for Security Hub CSPM, and don't use this configuration item for other purposes, we recommend turning off recording for it in AWS Config. This can reduce your AWS Config costs" [22 Config setup]. "This resource type often ranks high in the CloudWatch dashboard due to a large volume of rule evaluations" [20 Config costs]. What you lose: "for accurate reporting on compliance status and to use AWS Config configuration timeline, you must record this resource type" [20 Config frequency].
8. **CONFIG-8** *(duplicate)* **Remove Config rules that repeat a Security Hub control.** "If Security Hub is already evaluating that control, then you should remove it from the conformance pack" [20 Config costs]. Security Hub adds its own copies regardless: "Security Hub CSPM creates these service-linked rules even if other instances of the same rules already exist" [22 Config setup]. "Customize conformance packs to ensure there are no duplicate rules" [6 Config].
9. **CONFIG-9** *(add-on)* **Remove rules and conformance packs nobody reviews.** "Remove or turn off these rules to reduce the number of evaluations performed." "Although conformance packs can be useful to manage multiple rules, they can impact costs" [16 Config]. Evaluations scale with scope: "If there are 50 resources attached to a rule , then that is 50 evaluations". For periodic rules, "choosing high value (24 Hours – maximum) will reduce the frequency between subsequent rule evaluations" [20 Config costs].
10. **CONFIG-10** *(overscope)* **Give non-production accounts a lighter recorder.** "Use multiple accounts to separate environment and workloads and adjust AWS Config recording strategy more granularly" [20 Config frequency].

Audit commands:

```sh
# What each recorder records, and how often.
aws configservice describe-configuration-recorders --output text \
  --query 'ConfigurationRecorders[].[name, recordingGroup.recordingStrategy.useOnly,
  recordingGroup.includeGlobalResourceTypes, recordingMode.recordingFrequency]'
aws configservice describe-configuration-recorder-status \
  --query 'ConfigurationRecordersStatus[].[name, recording]' --output text

# Resource types that have produced configuration items, then the count for one type.
aws cloudwatch list-metrics --namespace AWS/Config --metric-name ConfigurationItemsRecorded \
  --query "Metrics[].Dimensions[?Name=='ResourceType'].Value[]" --output text
aws cloudwatch get-metric-statistics --namespace AWS/Config \
  --metric-name ConfigurationItemsRecorded \
  --dimensions Name=ResourceType,Value=AWS::EC2::NetworkInterface \
  --start-time "${START}T00:00:00Z" --end-time "${END}T00:00:00Z" \
  --period 86400 --statistics Sum --query 'sum(Datapoints[].Sum)'

# Rules, who created them, and conformance packs.
aws configservice describe-config-rules \
  --query 'ConfigRules[].[ConfigRuleName, Source.Owner, CreatedBy]' --output text
aws configservice describe-conformance-packs \
  --query 'ConformancePackDetails[].ConformancePackName' --output text
```

## 7. Security services

These services are priced by the volume they analyze, so the bill grows with the accounts and data they watch, without anyone deciding to spend more: "AWS often charges based on usage, such as the number of API calls, the volume of data processed, or the amount of data stored" [28]. Each reports its own estimated cost per feature. GuardDuty has `GetUsageStatistics`: "Lists Amazon GuardDuty usage statistics over the last 30 days for the specified detector ID" [23 GetUsageStatistics]. Macie's `GetUsageTotals` "returns total estimated usage costs for your account, grouped by usage metric" [24 cost review]. Inspector has `ListUsageTotals`: "Lists the Amazon Inspector usage totals over the last 30 days" [25 ListUsageTotals]. Every rule here needs the security owner's agreement and a statement of what is lost (`CUT-6`).

1. **SECOPS-1** *(add-on)* **Review each GuardDuty protection plan against the workload it protects.** Most plans are on by default (`SPEND-9`): they "will be automatically enabled for new GuardDuty accounts (except Runtime Monitoring)". Each is a separate switch: "you have the flexibility and choice of deciding which plans to turn on or off at any time". The base cannot go: "The default threat detection in GuardDuty cannot be disabled" [23 pricing]. Candidates are plans with large volume whose findings nobody triages, such as S3 data-event analysis on busy buckets or Runtime Monitoring, which is "based on the number and size of protected workloads, measured in virtual CPUs (vCPUs)" [23 pricing]. Filtering your own logs does not help: "Your individual service log configuration or filtering rules (for VPC Flow Logs, DNS Logs, CloudTrail Events, S3 Data Events, Kubernetes Audit Logs, and Lambda Network Logs) do not impact the logs/events processed by GuardDuty" [23 costs]. Each plan's documentation says what disabling it removes. For S3: "GuardDuty will no longer generate S3 Protection finding types for your account in that Region" [23 S3 Protection].
2. **SECOPS-2** *(add-on)* **Check each feature again after its free trial.** "After the 30-day free trial ends, S3 Protection doesn't get disabled automatically" [23 S3 Protection]. Every plan you add later starts its own trial: "you can still receive a new 30-day trial for any additional GuardDuty protection plans you enable, provided you haven't enabled them yet" [23 pricing]. Inspector's is shorter: "When you activate a scan type, you automatically enroll in a 15-day free trial for that scan type" [25 usage]. A trial can understate the bill: Macie's automated discovery "is paused when 150 GB of uncompressed data has been analyzed for an account that's enrolled in the free trial" [24 costs].
3. **SECOPS-3** *(add-on)* **When you turn off Runtime Monitoring, turn off all of it and clean up.** There are two switches, and "when you disable Runtime Monitoring, you will also need to disable EKS Runtime Monitoring; otherwise, you will continue incurring usage cost for EKS Runtime Monitoring." "To prevent an impact on your usage statistics, make sure to remove the GuardDuty security agent from your resource" [23 Runtime cleanup]. The endpoints stay behind (`CUT-4`). Expect one charge to move rather than vanish: "If the agent stops transmitting event data, GuardDuty reverts to charging via VPC Flow Logs" [23 costs].
4. **SECOPS-4** *(add-on)* **Account for the second bill behind malware and agentless scanning.** "EBS snapshots are required for GuardDuty Malware Protection for EC2 and are priced separately from GuardDuty Malware Protection for EC2" [23 pricing]. "Snapshot storage costs are priced separately from Inspector agentless scanning of EC2" [25 pricing]. Retained snapshots exist only if someone asked for them: "By default, the snapshots retention setting is turned off" [23 Malware settings].
5. **SECOPS-5** *(duplicate)* **Disable Security Hub controls on global resources in every Region but one.** "We recommend disabling some AWS Security Hub CSPM controls to reduce finding noise and usage costs." Security Hub "charges you based on the number of checks per account per Region", so "you should also disable controls that involve global resources in all Regions except the Region that records global resources". The exception: "If a control involves global resources but is available in only one Region, disabling it in that Region prevents you from getting any findings for the underlying resource" [22 controls to disable].
6. **SECOPS-6** *(add-on)* **Disable controls whose findings nobody will act on; suppressing a finding saves nothing.** "If you disable a control, Security Hub CSPM doesn't run security checks for it and you aren't charged for it" [22 control findings]. Dropping a whole standard saves less than it looks: "You are only charged once for a check when identical controls that are common across different standards are evaluated against the same resource." There is also a second bill: "AWS Config is required for AWS security checks, and configuration items are priced separately from Security Hub CSPM" [22 CSPM pricing]; see `CONFIG-3` and `CONFIG-7`.
7. **SECOPS-7** *(overscope)* **Exclude buckets from Macie automated discovery, or turn it off.** "By default, Macie performs automated sensitive data discovery for all the S3 general purpose buckets for your account." AWS's own example of what to exclude: "you might exclude buckets that typically store AWS logging data, such as AWS CloudTrail event logs" [24 configure]. "To manage costs for automated sensitive data discovery, you can exclude individual S3 buckets from the analyses" [24 costs]. Disabling it loses the results after 30 days (`CUT-3`).
8. **SECOPS-8** *(overscope)* **Choose Inspector scan types and the image rescan setting deliberately.** "Total monthly cost is based on a combination of the number of images initially scanned when pushed into Amazon ECR and the number of times those images are rescanned per month" [25 pricing]. Rescans are not triggered by you: "If you have configured your ECR repository for continuous scanning, rescans occur automatically when Amazon Inspector adds a new Common Vulnerabilities and Exposures (CVE) to it's database" [25 usage]. Before you deactivate a scan type, keep the findings: "If you want to keep a record of your findings, you can export them to an Amazon Simple Storage Service (Amazon S3) bucket as a findings report" [25 deactivate].
9. **SECOPS-9** *(add-on)* **Keep Detective only if investigators open it.** "You are charged per gigabyte (GB) ingested per account/Region/month" [26 pricing]. Its extra sources are separate switches: "An optional data source package can be started or stopped for a behavior graph at any time." Stopping leaves a permanent gap: "When a data source is restarted Detective does not retroactively ingest data" [26 source data]. For evidence, apply `PROOF-5` with the event source `detective.amazonaws.com`.
10. **SECOPS-10** *(add-on)* **Check the Shield Advanced renewal date now.** "AWS Shield Advanced is available as a monthly subscription starting at $3,000/month with a one-year commitment". "AWS Shield Advanced subscriptions auto-renew annually", and the window to cancel is "within 30 days prior and 5 days prior to your renewal date". One member account commits the whole organization: the fee "is billed per payer account where that payer account, or at least one linked account, is subscribed to AWS Shield Advanced". What you lose by leaving: "All AWS Shield Advanced benefits, including DDoS cost protection, are subject to your fulfillment of the 1-year subscription commitment." What remains: "AWS Shield Standard provides automatic DDoS protection for all AWS customers at no additional cost" [27].

Audit commands:

```sh
# GuardDuty: which features are on, and what each cost over the last 30 days.
DETECTOR=$(aws guardduty list-detectors --query 'DetectorIds[0]' --output text)
aws guardduty get-detector --detector-id "$DETECTOR" \
  --query 'Features[].[Name, Status]' --output text
aws guardduty get-usage-statistics --detector-id "$DETECTOR" \
  --usage-statistic-type SUM_BY_FEATURES \
  --usage-criteria '{"Features":["FLOW_LOGS","CLOUD_TRAIL","DNS_LOGS","S3_DATA_EVENTS",
    "EKS_AUDIT_LOGS","EBS_MALWARE_PROTECTION","RDS_LOGIN_EVENTS","LAMBDA_NETWORK_LOGS",
    "EKS_RUNTIME_MONITORING","EC2_RUNTIME_MONITORING","FARGATE_RUNTIME_MONITORING",
    "RDS_DBI_PROTECTION_PROVISIONED","RDS_DBI_PROTECTION_SERVERLESS","AI_PROTECTION"]}' \
  --query 'UsageStatistics.SumByFeature[].[Total.Amount, Feature]' --output text | sort -rn

# Macie, Inspector, Security Hub, Detective, Shield Advanced.
aws macie2 get-usage-totals --query 'usageTotals[].[estimatedCost, type]' --output text
aws macie2 get-automated-discovery-configuration --query status
aws inspector2 list-usage-totals \
  --query 'totals[].usage[].[estimatedMonthlyCost, type]' --output text
aws securityhub get-enabled-standards --query 'StandardsSubscriptions[].StandardsArn'
aws detective list-graphs --query 'GraphList[].Arn'
aws shield describe-subscription --query 'Subscription.[EndTime, AutoRenew]'
```

## 8. Network paths

1. **ROUTE-1** *(path)* **Send S3 and DynamoDB traffic through gateway endpoints, not a NAT gateway.** "When you provision a NAT gateway, you are charged for each hour that your NAT gateway is available and each gigabyte of data that it processes" [29 NAT pricing]. The per-gigabyte fee applies "regardless of where the data is being transferred to or from" [6 VPC], including to AWS's own services. "There is no additional charge for using gateway endpoints" [29 gateway endpoints]. At 2021 prices: "if you add a (completely free) S3 gateway endpoint to your private subnet, suddenly that petabyte of traffic to and from S3 stops costing you $45,000 a month and becomes absolutely free" [4 NAT]. The limit: "Traffic that's destined for the service (Amazon S3 or DynamoDB) in a different Region goes to the internet gateway because prefix lists are specific to a Region" [29 gateway endpoints].
2. **ROUTE-2** *(path)* **Measure what a NAT gateway carries before you add interface endpoints.** "If most traffic through your NAT gateway is to AWS services that support interface endpoints or gateway endpoints, consider creating an interface endpoint or gateway endpoint for these services" [29 NAT pricing]. An interface endpoint has its own meter: "You will be billed for each hour that your VPC endpoint remains provisioned in each Availability Zone, irrespective of the state of its association with the service" [29 PrivateLink pricing]. It pays for itself only when the NAT processing fees it removes exceed its own hourly and per-gigabyte charges.
3. **ROUTE-3** *(idle)* **Delete NAT gateways that carry nothing.** "A NAT Gateway is considered to be inactive if no data (0 bytes) was processed in the last 30 days. NAT Gateways have hourly charges and data processed charges" [9 Inactive NAT Gateways]. They are often created without a decision: "an awful lot of tutorials set up private subnets as a matter of course, and it's not immediately obvious that a Managed NAT Gateway is included" [4 NAT]. Apply `PROOF-10` first.
4. **ROUTE-4** *(idle)* **Delete interface endpoints with no traffic.** "A VPC interface endpoint is considered to be inactive if it has no data processed in the last 30 days. VPC interface endpoints have hourly charges and data processing costs" [9 Inactive VPC interface endpoints]. "Such hourly billing for your VPC endpoint will stop when you delete it" [29 PrivateLink pricing]. The `BytesProcessed` metric in the `AWS/PrivateLinkEndpoints` namespace "is the number of bytes billed to the owner of the endpoint" [29 endpoint metrics].
5. **ROUTE-5** *(orphan)* **Release unassociated Elastic IP addresses, and count every public IPv4 address.** "AWS charges for all public IPv4 addresses, including public IPv4 addresses associated with running instances and Elastic IP addresses" [29 Public IP Insights]. The rate since February 2024 is "$0.005 per IP per hour for all public IPv4 addresses, whether attached to a service or not" [20 Public IPv4]. Trusted Advisor flags the orphan case: "An allocated Elastic IP address (EIP) is not associated with a running Amazon EC2 instance" [9 Unassociated Elastic IP Addresses].
6. **ROUTE-6** *(path)* **Keep chatty traffic inside one Availability Zone where availability allows.** Datadog found that "organizations spend almost as much on sending data from one availability zone (AZ) to another as they do on all other types of data transfer combined", and "98 percent of organizations are affected by cross-AZ charges" [5]. For NAT, "ensure that the resources are in the same Availability Zone as the NAT gateway. Alternatively, create a NAT gateway in each Availability Zone with resources" [29 NAT pricing]. Load balancers differ: "Network Load Balancers still charge cross-AZ fees!" [4 2025].

Audit commands:

```sh
aws ec2 describe-nat-gateways --filter Name=state,Values=available \
  --query 'NatGateways[].[NatGatewayId, VpcId, SubnetId]' --output text
aws ec2 describe-vpc-endpoints --output text \
  --query 'VpcEndpoints[].[VpcEndpointId, VpcEndpointType, ServiceName, length(SubnetIds)]'
aws ec2 describe-addresses --query 'Addresses[?!AssociationId].[PublicIp, AllocationId]' --output text
```

## 9. Retention

1. **KEEP-1** *(retention)* **Abort incomplete multipart uploads on every bucket.** "These incomplete parts incur storage costs until the upload process is finished, or until the incomplete parts are removed." "When you create your lifecycle rule to expire incomplete multipart uploads, we recommend 7 days as a good starting point" [31 Storage Lens]. The rule is safe to apply: "No objects are deleted by this lifecycle action" [31 abort uploads].
2. **KEEP-2** *(retention)* **Expire noncurrent versions on versioned buckets.** "Without a noncurrent-version-expiration rule, versioned buckets accumulate noncurrent objects indefinitely" [1 COST03-BP03]. Storage Lens gives a threshold: when noncurrent versions exceed 10 percent of storage, "you might be storing too many object versions" [31 Storage Lens].
3. **KEEP-3** *(retention)* **Give every bucket a lifecycle rule, or a recorded reason for having none.** "A bucket with no S3 Lifecycle configuration might have storage that you no longer need or can migrate to a lower-cost storage class" [31 Storage Lens]. To see what a bucket holds, "you can't go far wrong by using S3 Storage Lens to take a look at just what's in there and what it's doing" [4 Turn Off]. Tiering is not free: "colder tiers cost less to store and more to read, and some impose minimum storage durations that make early deletion expensive" [1 COST03-BP03]. Standard-Infrequent Access also penalizes small objects: "There is a minimum billable object size of 128KB" [6 S3].
4. **KEEP-4** *(retention)* **Age out snapshots, and review those whose source is gone.** "A workload can enforce strict retention on its object storage while accumulating years of forgotten database snapshots and log data" [1 COST03-BP03]. Thrifty's default maximum age is 90 days, and it flags "EBS snapshots whose source volume no longer exists and that are not used by an AMI or managed by a backup policy" [7 ebs]. Two limits: "You can't delete a snapshot of the root device of an EBS volume used by a registered AMI" [32 delete snapshot], and deleting a snapshot may not cut the bill (`CUT-5`).
5. **KEEP-5** *(retention)* **Add lifecycle policies to container registries.** Trusted Advisor flags it: "An Amazon ECR private repository doesn't have any lifecycle policies configured" [9 Amazon ECR Repository without lifecycle policy configured].
6. **KEEP-6** *(orphan)* **Disable unused KMS keys before scheduling deletion, and delete secrets nobody retrieves.** "Each AWS KMS key that you create in AWS KMS costs $1/month (prorated hourly)." Scheduling deletion stops the charge: "There is no charge for customer managed KMS keys that you manage and are scheduled for deletion" [12 pricing]. The evidence is weak by AWS's own account: "Do not solely rely on last usage information when deleting unused keys" [12 past usage]. A secret costs $0.40 per month in the pricing page's example [13 pricing]; its `LastAccessedDate` "is omitted if the secret has never been retrieved in the Region" [13 DescribeSecret]. At these prices, apply `SPEND-4` before spending an afternoon on it.
7. **KEEP-7** *(path)* **Enable S3 Bucket Keys on SSE-KMS buckets with heavy request traffic.** "Using a bucket-level key for SSE-KMS can reduce AWS KMS request costs by up to 99 percent by decreasing the request traffic from Amazon S3 to AWS KMS." Two limits. "When you configure an S3 Bucket Key, objects that are already in the bucket do not use the S3 Bucket Key." "After you enable an S3 Bucket Key, your AWS KMS CloudTrail events log your bucket ARN instead of your object ARN" [31 Bucket Keys].

Audit commands:

```sh
# Buckets with no lifecycle configuration. A bucket you cannot read is also printed.
for b in $(aws s3api list-buckets --query 'Buckets[].Name' --output text); do
  aws s3api get-bucket-lifecycle-configuration --bucket "$b" >/dev/null 2>&1 || echo "$b"
done

# Snapshots, oldest first. Secrets by last retrieval. One key's last use.
aws ec2 describe-snapshots --owner-ids self \
  --query 'Snapshots[].[StartTime, VolumeSize, SnapshotId, VolumeId]' --output text | sort | head -50
aws secretsmanager list-secrets --query 'SecretList[].[LastAccessedDate, Name]' --output text | sort
aws kms get-key-last-usage --key-id "$KEY_ID"
```

## 10. Unattached and idle resources

Published criteria for calling a resource idle. Quote the one you used (`PROOF-11`).

| Resource | Compute Optimizer [10 idle] | Trusted Advisor [9] | Thrifty default [7] |
|---|---|---|---|
| EC2 instance | Peak CPU below 5% and network under 5 MB per day, for 14 days | Daily CPU at or below 10% and network at or below 5 MB, on 4 of 14 days | Average CPU below 20% for 30 days |
| EBS volume | Unattached for 32 days, or under 1 read or write per day | Unattached, or under 1 IOPS per day for 7 days | No attachments |
| NAT gateway | No route table, no connections, no packets, for 32 days | 0 bytes in 30 days | 0 bytes out |
| RDS instance | No connections, low CPU and low I/O | No connection in 7 days | No connections for 30 days |
| Load balancer | Not covered | Under 100 requests per day for 7 days, Classic only | No targets |
| Interface endpoint | Not covered | 0 bytes in 30 days | Not covered |
| DynamoDB provisioned table | No consumed capacity for 14 days | Not covered | Data unchanged for 90 days |
| SageMaker endpoint | Zero invocations for 14 days | Not covered | Not covered |

1. **IDLE-1** *(orphan)* **Snapshot and delete unattached volumes.** "Charges begin when a volume is created" [9 Underutilized Amazon EBS volumes], and they are for the provisioned size: "if you create a 20GB EBS Volume and only utilize 1GB of it, you are still charged for all 20GB" [6 EBS]. See `CUT-2` and `CUT-4`.
2. **IDLE-2** *(orphan)* **Delete load balancers with no targets or no requests.** "Application load balancers with no targets attached still cost money and should be deleted" [7 ec2]. Trusted Advisor checks only Classic Load Balancers (`HUNT-9`), so check the others yourself with `RequestCount` or `ProcessedBytes`. For a Network Load Balancer the byte count is real traffic only: "This count includes traffic to and from targets, minus health check traffic" [30 NLB].
3. **IDLE-3** *(idle)* **Stop or schedule non-production compute.** "Pre-production resources are the biggest targets and should always require scheduled start/stop at launch when feasible" [3 Usage]. The usual leftovers: "A test environment left running overnight, a snapshot taken before a risky change, and a load balancer stranded after a migration all keep billing until someone notices" [1 COST03-BP01]. A stopped instance still pays for its attached volumes, which it may not need: "Instances that are stopped may no longer need any attached EBS volumes" [7 ebs].
4. **IDLE-4** *(idle)* **Find databases with no connections.** Trusted Advisor's test: "An active DB instance has not had a connection in the last 7 days" [9 Amazon RDS idle DB instances]. Compute Optimizer's: "The DB instance is not a read replica, and had no database connections, low CPU usage, and low read/write activity over the lookback period" [10 idle]. The metric to read is `DatabaseConnections`: "The number of client network connections to the database instance" [34 metrics]. Take a final snapshot and delete; stopping is temporary (`CUT-5`).
5. **IDLE-5** *(idle)* **Check hourly-billed endpoints and clusters for zero use.** SageMaker: "The endpoint had zero invocations over the 14-day lookback period" [10 idle]. Redshift: "A running cluster has not had a connection in the last 7 days" [9 Underutilized Amazon Redshift Clusters]. Network Firewall: "A Network Firewall is considered to be inactive if all its endpoints have no data processed the last 30 days. Network Firewall endpoints incur hourly charges" [9 Inactive AWS Network Firewall].
6. **IDLE-6** *(oversize)* **Treat idle container capacity as a sizing problem, not a deletion.** "83 percent of container costs are associated with idle resources", split between over-provisioned clusters and "resource requests that are larger than their workloads require". It will not reach zero: "We don't expect that wasted container spend can be eliminated entirely" [5].

Audit commands:

```sh
aws ec2 describe-volumes --filters Name=status,Values=available \
  --query 'Volumes[].[Size, VolumeType, VolumeId, CreateTime]' --output text | sort -rn
aws ec2 describe-instances --filters Name=instance-state-name,Values=stopped \
  --query 'Reservations[].Instances[].[InstanceId, StateTransitionReason]' --output text
aws elbv2 describe-load-balancers \
  --query 'LoadBalancers[].[Type, LoadBalancerName, LoadBalancerArn]' --output text
aws rds describe-db-instances \
  --query 'DBInstances[].[DBInstanceIdentifier, DBInstanceClass, DBInstanceStatus]' --output text
aws sagemaker list-endpoints \
  --query 'Endpoints[].[EndpointName, EndpointStatus, CreationTime]' --output text
```

## 11. Version and generation surcharges

1. **LEGACY-1** *(legacy)* **Upgrade EKS clusters before standard support ends, or set the upgrade policy.** "A minor version is under standard support in Amazon EKS for the first 14 months after it's released." Then the surcharge starts without anyone acting: "Extended support is enabled by default" [33 versions]. The price goes from $0.10 to "$0.60 per cluster per hour (Standard Kubernetes version support + $0.50 per cluster per hour)" [33 pricing]. You can opt out with `aws eks update-cluster-config --name "$CLUSTER" --upgrade-policy supportType=STANDARD`, with a consequence and a deadline: "If a cluster upgrade policy has extended support disabled, it will be automatically upgraded to the next Kubernetes version." "You cannot disable extended support once your cluster has entered it" [33 disable].
2. **LEGACY-2** *(legacy)* **Upgrade RDS engines before RDS Extended Support starts.** "You will incur charges for all engines enrolled in RDS Extended Support beginning the day after the RDS end of standard support date." Standbys count: "RDS Extended Support charges apply to standby instances in Multi-AZ deployments." Pick a target with a long life: "The charges will restart if your target engine version enters RDS Extended Support in the future" [34 charges]. The meter is the instance size: "RDS Extended Support is priced per vCPU per hour" [34 MySQL pricing].
3. **LEGACY-3** *(legacy)* **Move gp2 volumes to gp3.** "The gp3 volumes offer enhanced performance capabilities at a 20 percent lower price per GB than gp2 volumes" [32 gp2 to gp3]. The change is online and free. "If your instance supports Elastic Volumes, you can do so without detaching the volume or restarting the instance." "There is no charge to modify the configuration of a volume" [32 modify]. Match the old volume's performance first: gp3 is cheaper "when you configure them at the same performance levels" [32 gp2 to gp3]. It is common: "The costs of gp2 volumes represent 58 percent of the average organization's EBS spend" [5].
4. **LEGACY-4** *(legacy)* **Plan the move from previous-generation instances to current ones.** Datadog found that "83 percent of organizations still use previous-generation EC2 instance types". "These organizations spend on average about 17 percent of their EC2 budget on them" [5]. Thrifty's default flags "older generation t2, m3, and m4 instance types" [7 ec2]. This is a migration with testing, not a switch.

Audit commands:

```sh
# EKS versions and their support dates, then each cluster's version and upgrade policy.
aws eks describe-cluster-versions --output text \
  --query 'clusterVersions[].[clusterVersion, status, endOfStandardSupportDate]'
for c in $(aws eks list-clusters --query 'clusters[]' --output text); do
  aws eks describe-cluster --name "$c" \
    --query 'cluster.[name, version, upgradePolicy.supportType]' --output text
done

# RDS engines and their lifecycle support setting. gp2 volumes, largest first.
aws rds describe-db-instances --output text \
  --query 'DBInstances[].[DBInstanceIdentifier, Engine, EngineVersion, EngineLifecycleSupport, MultiAZ]'
aws ec2 describe-volumes --filters Name=volume-type,Values=gp2 \
  --query 'Volumes[].[Size, VolumeId]' --output text | sort -rn
```

---

## Checklist for one account

1. Pull last month's cost by service. Keep every service above your action threshold (`SPEND-3`, `SPEND-4`, `HUNT-1`).
2. Break CloudTrail, CloudWatch, AWS Config and each security service down by usage type, and match the usage types to rules (`HUNT-2`). Read each security service's own usage report (section 7).
3. Work the classes in order: `add-on`, `duplicate` and `overscope` first, because they carry the least risk to a running workload.
4. For each candidate, find who turned it on (`SPEND-9`) and whether anything consumes its output (`PROOF-5`).
5. For storage, set expiry where the default is forever: log groups, multipart uploads, noncurrent versions, snapshots (`WATCH-1`, `KEEP-1`, `KEEP-2`, `KEEP-4`).
6. Pull the free idle recommendations and check the resource types they skip (`HUNT-8`, `HUNT-9`, section 10). Prove non-use over a full business cycle (`PROOF-1`, `PROOF-10`).
7. Write each finding in the report shape, with cost, evidence, owner, undo and what is lost (`CUT-6`).
8. Remove in the reversible order (`CUT-1`, `CUT-2`), then confirm the saving in the bill (`CUT-7`) and fix what created the waste (`CUT-8`).

---

## References

All pages were read on 2026-11-30. Most AWS documentation pages carry no date. AWS serves each one as Markdown at the same URL with `.md` in place of `.html`.

**Principles and vocabulary**

1. AWS Well-Architected Framework, cost optimization (framework last updated 2026-11-16): https://docs.aws.amazon.com/wellarchitected/latest/framework/cost-optimization.html. Cited by best-practice ID, e.g. COST03-BP02 → https://docs.aws.amazon.com/wellarchitected/latest/framework/cost03-bp02.html. "trade-offs" is https://docs.aws.amazon.com/wellarchitected/latest/framework/cost-understanding-tradeoffs.html.
2. AWS Well-Architected Cost Optimization Pillar whitepaper (2024-06-27; marked "for historical reference only"): https://docs.aws.amazon.com/wellarchitected/latest/cost-optimization-pillar/welcome.html. It numbers the same practices differently from reference 1: its COST04-BP01 is "Track resources over their lifetime", at https://docs.aws.amazon.com/wellarchitected/latest/cost-optimization-pillar/cost_decomissioning_resources_track.html.
3. FinOps Foundation, FinOps Framework capabilities. "Usage" is Usage Optimization: https://www.finops.org/framework/capabilities/usage-optimization/. "Rate" is Rate Optimization: https://www.finops.org/framework/capabilities/rate-optimization/.

**Practitioners and measurement**

4. Corey Quinn, Last Week in AWS blog. Cited by short name. Prices in the older posts are out of date.
    - Turn Off: "To Save Money on Your AWS Bill, Turn That S— Off" (2021-06-02): https://www.lastweekinaws.com/blog/to-save-money-on-your-aws-bill-turn-that-s-off/
    - Mailbag: "Reader Mailbag: AWS Billing" (2020-09-23): https://www.lastweekinaws.com/blog/reader-mailbag-billing/
    - AMA: "Ask Me Anything About AWS Billing" (2020-03-17): https://www.lastweekinaws.com/blog/ask-me-anything-about-aws-billing/
    - Margins: "Why Your AWS Bill is Likely a Product of 2-Pizza Teams" (2021-09-15): https://www.lastweekinaws.com/blog/awss-per-service-margins/
    - NAT: "The AWS Managed NAT Gateway is Unpleasant and Not Recommended" (2021-11-24): https://www.lastweekinaws.com/blog/the-aws-managed-nat-gateway-is-unpleasant-and-not-recommended/
    - Prime Day: "The Amazon Prime Day 2023 AWS Bill" (2023-08-16): https://www.lastweekinaws.com/blog/the-amazon-prime-day-2023-aws-bill/
    - 2025: "AWS in 2025: The Stuff You Think You Know That's Now Wrong" (2025-08-20): https://www.lastweekinaws.com/blog/aws-in-2025-the-stuff-you-think-you-know-thats-now-wrong/
5. Datadog, "State of Cloud Costs" (2024-06-13; AWS data from May 2023 to April 2024): https://www.datadoghq.com/state-of-cloud-costs/
6. Vantage, Cloud Cost Handbook: https://handbook.vantage.sh/. Cited by page, with each page's last update.
    - CloudWatch (2021-09-26): https://handbook.vantage.sh/aws/services/cloudwatch-pricing/
    - VPC (2021-07-19): https://handbook.vantage.sh/aws/services/vpc-pricing/
    - EC2-Other (2021-07-11): https://handbook.vantage.sh/aws/services/ec2-other-pricing/
    - EBS (2023-09-26): https://handbook.vantage.sh/aws/services/ebs-pricing/
    - Config (2023-10-06): https://handbook.vantage.sh/aws/services/config-pricing/
    - S3 (2024-02-02): https://handbook.vantage.sh/aws/services/s3-pricing/
    - VPC Flow Logs (2024-06-14): https://handbook.vantage.sh/aws/services/vpc-flow-logs-pricing/
7. Turbot, AWS Thrifty mod for Powerpipe, release v1.2.0 (2026-05-28): https://github.com/turbot/steampipe-mod-aws-thrifty. Cited by control file at the commit that was read, e.g. ebs → https://raw.githubusercontent.com/turbot/steampipe-mod-aws-thrifty/72680a5f5d1a85595b9cb762d793c568b7fd4633/controls/ebs.pp. The other files cited are `ec2.pp`, `network.pp`, `rds.pp` and `dynamodb.pp` in the same directory.

**Finding and proving**

8. AWS Billing and Cost Management, User Guide and API Reference. Cited by page.
    - Cost Explorer: https://docs.aws.amazon.com/cost-management/latest/userguide/ce-what-is.html
    - Filtering: https://docs.aws.amazon.com/cost-management/latest/userguide/ce-filtering.html
    - GetCostAndUsage: https://docs.aws.amazon.com/aws-cost-management/latest/APIReference/API_GetCostAndUsage.html
    - GetCostAndUsageWithResources: https://docs.aws.amazon.com/aws-cost-management/latest/APIReference/API_GetCostAndUsageWithResources.html
    - Cost Optimization Hub: https://docs.aws.amazon.com/cost-management/latest/userguide/cost-optimization-hub.html
    - COH setup: https://docs.aws.amazon.com/cost-management/latest/userguide/coh-getting-started.html
    - COH savings: https://docs.aws.amazon.com/cost-management/latest/userguide/coh-savings-opportunities.html
9. AWS Trusted Advisor check reference, "Cost optimization": https://docs.aws.amazon.com/awssupport/latest/user/cost-optimization-checks.html. Cited by check name. "plans" is https://docs.aws.amazon.com/awssupport/latest/user/trusted-advisor.html.
10. AWS Compute Optimizer. "idle" is "Viewing idle resource recommendations": https://docs.aws.amazon.com/compute-optimizer/latest/ug/view-idle-recommendations.html. "pricing" is https://aws.amazon.com/compute-optimizer/pricing/.
11. IAM User Guide, "Refine permissions in AWS using last accessed information": https://docs.aws.amazon.com/IAM/latest/UserGuide/access_policies_last-accessed.html. "view" is "View last accessed information for IAM": https://docs.aws.amazon.com/IAM/latest/UserGuide/access_policies_last-accessed-view-data.html.
12. AWS Key Management Service. Cited by page.
    - past usage: "Determine past usage of a KMS key": https://docs.aws.amazon.com/kms/latest/developerguide/monitoring-keys-determining-usage.html
    - deleting: "Delete an AWS KMS key": https://docs.aws.amazon.com/kms/latest/developerguide/deleting-keys.html
    - pricing: https://aws.amazon.com/kms/pricing/
13. AWS Secrets Manager. "DescribeSecret" is https://docs.aws.amazon.com/secretsmanager/latest/apireference/API_DescribeSecret.html. "pricing" is https://aws.amazon.com/secrets-manager/pricing/.

**Logging and monitoring**

14. AWS CloudTrail User Guide and API Reference. Cited by page.
    - trail costs: "Managing CloudTrail trail costs": https://docs.aws.amazon.com/awscloudtrail/latest/userguide/cloudtrail-trail-manage-costs.html
    - Cost Explorer: "Viewing your CloudTrail cost and usage with AWS Cost Explorer": https://docs.aws.amazon.com/awscloudtrail/latest/userguide/cloudtrail-costs.html
    - Insights costs: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/insights-events-costs.html
    - management events: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/logging-management-events-with-cloudtrail.html
    - data events: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/logging-data-events-with-cloudtrail.html
    - recursive logging: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/cloudtrail-trail-recursive-logging.html
    - log files: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/cloudtrail-working-with-log-files.html
    - stop CloudWatch Logs: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/stop-cloudtrail-from-sending-events-to-cloudwatch-logs.html
    - event history: https://docs.aws.amazon.com/awscloudtrail/latest/userguide/view-cloudtrail-events.html
    - security: "Security best practices in AWS CloudTrail": https://docs.aws.amazon.com/awscloudtrail/latest/userguide/best-practices-security.html
    - PutInsightSelectors: https://docs.aws.amazon.com/awscloudtrail/latest/APIReference/API_PutInsightSelectors.html
    - LookupEvents: https://docs.aws.amazon.com/awscloudtrail/latest/APIReference/API_LookupEvents.html
15. AWS CloudTrail pricing: https://aws.amazon.com/cloudtrail/pricing/
16. AWS Knowledge Center (re:Post). Cited by short name.
    - CloudTrail increase: "Why did my CloudTrail cost and usage increase unexpectedly?": https://repost.aws/knowledge-center/remove-duplicate-cloudtrail-events
    - CloudTrail compliance: "How can I optimize CloudTrail costs and still maintain compliance?": https://repost.aws/knowledge-center/optimize-cloudtrail-compliance
    - CloudWatch charges: "How do I reduce and prevent CloudWatch charges?" (updated 2026-03-06): https://repost.aws/knowledge-center/cloudwatch-understand-and-reduce-charges
    - Logs bill: "How do I identify the log group that causes a sudden increase in my CloudWatch Logs bill?": https://repost.aws/knowledge-center/cloudwatch-logs-bill-increase
    - Vended logs: "What are the VendedLog-Bytes charges on my AWS bill?" (updated 2026-04-22): https://repost.aws/knowledge-center/cloudwatch-vended-log-billed-charges
    - Config: "How can I optimize AWS Config costs and effectively manage resource configurations?": https://repost.aws/knowledge-center/optimize-aws-config
17. Amazon CloudWatch User Guide, "Analyzing, optimizing, and reducing CloudWatch costs": https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/cloudwatch_billing.html. Sections are cited by heading.
18. Amazon CloudWatch pricing: https://aws.amazon.com/cloudwatch/pricing/. Prices quoted are from its worked examples, which use US East.
19. Amazon CloudWatch Logs User Guide and API Reference. Cited by page.
    - retention: "Working with log groups and log streams": https://docs.aws.amazon.com/AmazonCloudWatch/latest/logs/Working-with-log-groups-and-streams.html
    - log classes: https://docs.aws.amazon.com/AmazonCloudWatch/latest/logs/CloudWatch_Logs_Log_Classes.html
    - DescribeQueries: https://docs.aws.amazon.com/AmazonCloudWatchLogs/latest/APIReference/API_DescribeQueries.html
20. AWS blog posts. Cited by short name.
    - GetMetricData: "Identifying resources driving Amazon CloudWatch GetMetricData charges using AWS CloudTrail" (2025-04-29): https://aws.amazon.com/blogs/mt/identifying-resources-driving-amazon-cloudwatch-getmetricdata-charges-using-aws-cloudtrail/
    - event selectors: "How to optimize AWS CloudTrail costs by using advanced event selectors" (2021-02-22): https://aws.amazon.com/blogs/mt/optimize-aws-cloudtrail-costs-using-advanced-event-selectors/
    - Config costs: "Cost Optimization recommendations for AWS Config" (2022-10-26, updated 2025-07-01): https://aws.amazon.com/blogs/mt/cost-optimization-recommendations-for-aws-config/
    - Config frequency: "Best practices for analyzing AWS Config recording frequencies" (2025-08-05, updated 2026-10-16): https://aws.amazon.com/blogs/mt/best-practices-for-analyzing-aws-config-recording-frequencies/
    - Config for Security Hub: "Optimize AWS Config for AWS Security Hub to effectively manage your cloud security posture" (2023-07-17): https://aws.amazon.com/blogs/security/optimize-aws-config-for-aws-security-hub-to-effectively-manage-your-cloud-security-posture/
    - Control Tower: "Customize AWS Config resource tracking in AWS Control Tower environment" (2022-08-15, updated 2026-02-01): https://aws.amazon.com/blogs/mt/customize-aws-config-resource-tracking-in-aws-control-tower-environment/
    - Public IPv4: "New – AWS Public IPv4 Address Charge + Public IP Insights" (2023-07-28): https://aws.amazon.com/blogs/aws/new-aws-public-ipv4-address-charge-public-ip-insights/
21. AWS Config Developer Guide and pricing. Cited by page.
    - recording: "Recording AWS Resources with AWS Config": https://docs.aws.amazon.com/config/latest/developerguide/select-resources.html
    - CLI: "Recording resources with the AWS CLI": https://docs.aws.amazon.com/config/latest/developerguide/select-resources-cli.html
    - dashboard: "Viewing the AWS Config Dashboard": https://docs.aws.amazon.com/config/latest/developerguide/viewing-the-aws-config-dashboard.html
    - pricing: https://aws.amazon.com/config/pricing/

**Security services**

22. AWS Security Hub User Guide and pricing. Cited by page.
    - controls to disable: "Suggested controls to disable in Security Hub CSPM": https://docs.aws.amazon.com/securityhub/latest/userguide/controls-to-disable.html
    - Config setup: "Enabling and configuring AWS Config for Security Hub CSPM": https://docs.aws.amazon.com/securityhub/latest/userguide/securityhub-setup-prereqs.html
    - control findings: "Generating and updating control findings": https://docs.aws.amazon.com/securityhub/latest/userguide/controls-findings-create-update.html
    - usage: "Monitoring usage and costs in Security Hub": https://docs.aws.amazon.com/securityhub/latest/userguide/security-hub-usage-page.html
    - EventBridge: "Using EventBridge for automated response and remediation": https://docs.aws.amazon.com/securityhub/latest/userguide/securityhub-cloudwatch-events.html
    - CSPM pricing: https://aws.amazon.com/security-hub/cspm/pricing/
23. Amazon GuardDuty User Guide, API Reference and pricing. Cited by page.
    - costs: "Monitoring GuardDuty Usage and Estimating Costs": https://docs.aws.amazon.com/guardduty/latest/ug/monitoring_costs.html
    - S3 Protection: https://docs.aws.amazon.com/guardduty/latest/ug/s3-protection.html
    - Runtime cleanup: "Disabling, uninstalling, and cleaning up resources in Runtime Monitoring": https://docs.aws.amazon.com/guardduty/latest/ug/runtime-monitoring-agent-resource-clean-up.html
    - Malware settings: https://docs.aws.amazon.com/guardduty/latest/ug/malware-protection-customizations.html
    - EventBridge: "Processing GuardDuty findings with Amazon EventBridge": https://docs.aws.amazon.com/guardduty/latest/ug/guardduty_findings_eventbridge.html
    - GetUsageStatistics: https://docs.aws.amazon.com/guardduty/latest/APIReference/API_GetUsageStatistics.html
    - pricing: https://aws.amazon.com/guardduty/pricing/
24. Amazon Macie User Guide. Cited by page.
    - costs: "Understanding estimated usage costs for Macie": https://docs.aws.amazon.com/macie/latest/user/account-mgmt-costs-calculations.html
    - cost review: "Reviewing estimated usage costs for Macie": https://docs.aws.amazon.com/macie/latest/user/account-mgmt-costs-review.html
    - configure: "Configuring settings for automated sensitive data discovery": https://docs.aws.amazon.com/macie/latest/user/discovery-asdd-account-configure.html
    - disable: "Disabling automated sensitive data discovery": https://docs.aws.amazon.com/macie/latest/user/discovery-asdd-account-disable.html
25. Amazon Inspector User Guide, API Reference and pricing. Cited by page.
    - usage: "Monitoring Usage and Cost in Amazon Inspector": https://docs.aws.amazon.com/inspector/latest/user/usage.html
    - deactivate: "Deactivating a scan type in Amazon Inspector": https://docs.aws.amazon.com/inspector/latest/user/deactivate-scans.html
    - ListUsageTotals: https://docs.aws.amazon.com/inspector/v2/APIReference/API_ListUsageTotals.html
    - pricing: https://aws.amazon.com/inspector/pricing/
26. Amazon Detective. "source data" is "Source data used in a Detective behavior graph": https://docs.aws.amazon.com/detective/latest/userguide/detective-source-data-about.html. "pricing" is https://aws.amazon.com/detective/pricing/.
27. AWS Shield pricing: https://aws.amazon.com/shield/pricing/
28. AWS decision guide, "Choosing AWS security, identity, and governance services" (updated 2024-12-30): https://docs.aws.amazon.com/decision-guides/latest/decision-guides/choosing-aws-security-services.html

**Network, storage and versions**

29. Amazon VPC and AWS PrivateLink documentation and pricing. Cited by page.
    - NAT pricing: "Pricing for NAT gateways": https://docs.aws.amazon.com/vpc/latest/userguide/nat-gateway-pricing.html
    - NAT metrics: "NAT gateway metrics and dimensions": https://docs.aws.amazon.com/vpc/latest/userguide/metrics-dimensions-nat-gateway.html
    - gateway endpoints: https://docs.aws.amazon.com/vpc/latest/privatelink/gateway-endpoints.html
    - endpoint metrics: "CloudWatch metrics for AWS PrivateLink": https://docs.aws.amazon.com/vpc/latest/privatelink/privatelink-cloudwatch-metrics.html
    - PrivateLink pricing: https://aws.amazon.com/privatelink/pricing/
    - Public IP Insights: "View public IP insights": https://docs.aws.amazon.com/vpc/latest/ipam/view-public-ip-insights.html
30. Elastic Load Balancing User Guides, CloudWatch metrics. "ALB" is https://docs.aws.amazon.com/elasticloadbalancing/latest/application/load-balancer-cloudwatch-metrics.html. "NLB" is https://docs.aws.amazon.com/elasticloadbalancing/latest/network/load-balancer-cloudwatch-metrics.html.
31. Amazon S3 User Guide. Cited by page.
    - Storage Lens: "Using Amazon S3 Storage Lens to optimize your storage costs": https://docs.aws.amazon.com/AmazonS3/latest/userguide/storage-lens-optimize-storage.html
    - abort uploads: "Configuring a bucket lifecycle configuration to delete incomplete multipart uploads": https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpu-abort-incomplete-mpu-lifecycle-config.html
    - Bucket Keys: "Reducing the cost of SSE-KMS with Amazon S3 Bucket Keys": https://docs.aws.amazon.com/AmazonS3/latest/userguide/bucket-key.html
32. Amazon EBS User Guide and AWS Prescriptive Guidance. Cited by page.
    - modify: "Modify an Amazon EBS volume using Elastic Volumes operations": https://docs.aws.amazon.com/ebs/latest/userguide/ebs-modify-volume.html
    - delete snapshot: "Delete an Amazon EBS snapshot": https://docs.aws.amazon.com/ebs/latest/userguide/ebs-deleting-snapshot.html
    - gp2 to gp3: "Migrate Amazon EBS volumes from gp2 to gp3": https://docs.aws.amazon.com/prescriptive-guidance/latest/optimize-costs-microsoft-workloads/ebs-migrate-gp2-gp3.html
33. Amazon EKS User Guide and pricing. Cited by page.
    - versions: "Understand the Kubernetes version lifecycle on EKS": https://docs.aws.amazon.com/eks/latest/userguide/kubernetes-versions.html
    - disable: "Prevent increased cluster costs by disabling EKS extended support": https://docs.aws.amazon.com/eks/latest/userguide/disable-extended-support.html
    - pricing: https://aws.amazon.com/eks/pricing/
34. Amazon RDS User Guide and pricing. Cited by page.
    - charges: "Amazon RDS Extended Support charges": https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/extended-support-charges.html
    - metrics: "Amazon CloudWatch metrics for Amazon RDS": https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/rds-metrics.html
    - MySQL pricing: https://aws.amazon.com/rds/mysql/pricing/
