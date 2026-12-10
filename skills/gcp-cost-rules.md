# Google Cloud Cost Rules

Rules for finding and removing Google Cloud spend that buys nothing: paid tiers and features that nobody reads, the same log stored twice, data kept by default, and resources that bill while stopped or idle. Each rule cites its source. Prices are list prices as the cited page printed them on 2026-11-30, usually for a US region; re-check a price before you rely on it. Idle thresholds are a recommender's defaults, not laws.

The advice is conservative. Every saving is paired with what it gives up, and nothing here removes the one complete copy of audit logs or baseline threat detection.

Sibling files: [aws-cost-rules.md](aws-cost-rules.md) and [cloudflare-cost-rules.md](cloudflare-cost-rules.md). The AWS file holds the provider-neutral method: principles (`SPEND`), proving that something is unused (`PROOF`) and removing it safely (`CUT`). The method families in this file add only what is specific to Google Cloud.

## How to use this file

- **Rule IDs are stable.** Cite a rule as `SINK-1` or `EXPIRE-1` in findings, tickets and commit messages. When you add a rule, append it to its section with the next number. Never renumber existing rules. Family names differ from those in the other rule files in this directory, so an ID identifies its file.
- **Families:**
  - `THRIFT`: principles specific to Google Cloud billing
  - `SKU`: finding candidates in billing data and recommendations
  - `EVIDENCE`: proving that something is unused
  - `RETIRE`: removing it safely
  - `SINK`: Cloud Logging and Cloud Audit Logs
  - `METRIC`: Cloud Monitoring, Managed Service for Prometheus and Cloud Trace
  - `POSTURE`: Security Command Center, Cloud Armor, Cloud IDS, scanners, secrets and keys
  - `EGRESS`: Cloud NAT, external IP addresses, network tiers and load balancers
  - `EXPIRE`: retention in Cloud Storage, snapshots, registries and BigQuery storage
  - `QUERY`: BigQuery compute
  - `STRAY`: idle and stopped resources, and services that bill while idle
  - `VERSION`: extended-support surcharges
- **Method and catalog.** `THRIFT`, `SKU`, `EVIDENCE` and `RETIRE` are the method and apply to every finding. The other families are a catalog of specific findings. Each catalog rule starts with its finding class in italics.
- **A catalog rule names a candidate, not a finding.** It becomes a finding when you have a dollar figure from the bill (`SKU`), evidence that nothing depends on it (`EVIDENCE`) and an owner who agrees.
- **Audit commands only read.** Every command in an Audit commands block is a `list`, `describe`, `get`, `read`, `search` or `query` call. None changes a resource. Commands that change state appear only inside rule text. None of the commands has been run against a live project; flags and field names were checked against the Google Cloud CLI's own help and API definitions.
- **Security wins ties.** See `LOG-6`, `LOG-9` and `LOG-10` in [high-level-security-rules.md](high-level-security-rules.md).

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
Cost:     $<n> per month, from <SKU or line item>, <period>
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
| Well-Architected Framework, cost optimization pillar [1] | Google Cloud | The four principles, with the rule that a saving must not hurt reliability or performance. |
| Cloud Billing documentation [2] | Google Cloud | How to find what is charging, and the stated limits of budgets, spend caps and the billing export. |
| Recommender and idle-resource documentation [3] | Google Cloud | Published criteria and observation windows for idle VMs, disks, addresses, clusters and projects. |
| Compute Engine, audit log and project lifecycle documentation [4, 5] | Google Cloud | What still bills after a stop, what each evidence source cannot see, and which deletions are final. |
| Observability pricing and cost-control pages [9–11] | Google Cloud | What Cloud Logging and Cloud Monitoring charge for, and the documented ways to reduce each. |
| Security service pricing and tier pages [12–14] | Google Cloud | Billing dimension, automatic enrollment and stated loss of coverage for each paid tier. |
| Network, storage and BigQuery pricing and documentation [15–18] | Google Cloud | Defaults that store or route at a cost, and the control for each. |
| GKE, Cloud SQL and serverless documentation [19–21] | Google Cloud | Version surcharges and services that bill with no traffic. |

### Additional (best hits only)

| Source | Author | Focus |
|---|---|---|
| Google Cloud Blog cost posts [6] | Google staff | Where Google's own cost specialists say to look first. Posts date from 2019 to 2024. |
| DoiT blog [7] | DoiT | A reseller's field notes on Cloud Logging spikes and BigQuery storage billing. |
| "We Burnt $72K testing Firebase + Cloud Run" [8] | Milkie Way | A first-person account of a runaway bill that a budget did not stop. |

---

## 0. Principles

The provider-neutral principles are `SPEND-1` to `SPEND-10` in [aws-cost-rules.md](aws-cost-rules.md). These add what is specific to Google Cloud.

1. **THRIFT-1** **Remove what is unused before anything else.** "Provision only the resources that you need, and pay only for the resources that you consume" [1]. "The easiest way to reduce your Google Cloud Platform (GCP) bill is to get rid of resources that are no longer being used" [6 Best practices].
2. **THRIFT-2** **Treat a budget as an alarm, not a brake.** "Setting an alerts-only budget doesn't automatically cap Google Cloud or Google Maps Platform usage or spending." "We recommend that you set your budget amount below your available funds, to account for delays in usage reporting" [2 budgets]. In the Milkie Way incident a small budget did not stop a five-figure bill: "Billing takes about a day to be synced, and that's why we noticed the charges the next day" [8 Part 1].
3. **THRIFT-3** **Do not count on a hard cap.** Spend-cap budgets cover one project and one eligible service, and they leave fixed costs running: "Spend caps don't pause any on-going, fixed usage associated with persistent resources (such as compute and storage services), which remain active and continue to accrue charges" [2 spend caps]. Cutting off billing is destructive, not a pause: "When billing is disabled for a project, some of your Google Cloud resources might be removed and become non-recoverable" [2 disable billing]. Automating the cut-off "doesn't guarantee that you won't spend more than your budget" [2 billing cut-off].
4. **THRIFT-4** **Put the limit on the meter itself.** "When you set up autoscaling, you can configure maximum scaling limits to ensure that costs remain within specified budgets" [1 usage]. The Milkie Way service had none that mattered: "The max-instances is preset to 1000, and concurrency set to 80" [8 Part 2]. Quotas on BigQuery (`QUERY-2`) work the same way.
5. **THRIFT-5** **List the defaults that cost money; nobody chose them.** Storage: "Soft delete is enabled by default for all buckets that support it, with a default retention duration of 7 days" [16 soft delete]. Network: "Premium Tier is the default tier for all Google Cloud data transfer. To use Standard Tier, you must specify it explicitly" [15 network pricing]. Compute: "Compute instances, by default, when created with gcloud or in the Google Cloud console come with an ephemeral external IP address" [6 Compute part 2]. Each is a candidate, not a mistake: check it against `EXPIRE-1`, `EGRESS-4` and `EGRESS-2`.
6. **THRIFT-6** **Remember that stopping is not deleting.** "For attached resources like disks or external IP addresses, you incur charges while the resources exist, regardless of the compute instance state" [4 lifecycle]. Commitments outlive the resource too: "If you have a committed use discount, then you continue to pay for the committed resources, regardless if you use them or not" [4 delete instance].
7. **THRIFT-7** **Check performance and reliability before you shrink anything.** "Analyze the relationship between resource utilization and application performance to determine whether you can downgrade to less expensive resources without affecting the user experience" [1 continuous]. Spare capacity is sometimes the reliability plan; the framework's alternative is to fix reliability so you can "avoid the need to overprovision resources as a safety net to handle outages" [1 value].
8. **THRIFT-8** **Label at creation, because labels are not retroactive.** "Use automation tools like Terraform to enforce labeling on every resource that is created" [1 culture]. "The cost data for a specific label only shows usage from the date that the label was applied to a resource" [2 standard export].

## 1. Finding candidates

1. **SKU-1** **Group the bill by SKU.** "To analyze the granular details of your costs and savings, group your costs by SKU." Reports stop there: "Data at the sub-SKU level (for example, by resource ID) isn't available" [2 reports]. The SKU usually names the feature that is charging.
2. **SKU-2** **Turn on the BigQuery billing export before you need it, and never delete its tables.** "Google Cloud billing data is not added retroactively for non-multi-region dataset locations, so you won't see Cloud Billing data from before you enable export" [2 export]. "If you delete any tables containing exported Cloud Billing data records, those records are gone and we can't backfill the deleted records" [2 export setup]. Moving the export loses continuity: "previously exported billing data isn't backfilled to your new dataset" [2 export].
3. **SKU-3** **Use the detailed export for per-resource cost, and count what the export itself costs.** "You incur BigQuery usage charges when you use BigQuery to store and analyze your billing usage and cost data." "For billing data, querying the Detailed cost export might cost more than querying the Standard export" [2 export]. Some cost never reaches a resource: "Some network data transfer, Cloud SQL backups in specific locations, and Storage Snapshot costs aren't included in the granular Cloud SQL instance costs in Cloud Billing export to BigQuery" [2 detailed export].
4. **SKU-4** **Treat the last two days as incomplete.** "Typically, your cost details are available within a day, but can sometimes take more than 24 hours" [2 standard export]. The export carries "no delivery or latency guarantees" [2 export tables].
5. **SKU-5** **Pull the free idle recommendations for every project and location.** "Google Cloud generates most recommendations and insights for free to all customers" [3 pricing]. "Idle resource recommendations begin 15 days after resource creation, and they are updated once every 24 hours" [3 idle resources]. Savings can be overstated: "The estimated savings in a recommendation doesn't consider existing committed use discounts that you have purchased that might apply to the resource" [2 FinOps hub]. Recommender IDs are in the table in section 2.
6. **SKU-6** **Note what the recommenders leave out.** The list of recommenders has none for Cloud Logging, Cloud Monitoring, the security tiers or idle Cloud Run services [3 recommenders]. The idle VM recommender skips VMs with local SSDs, GPUs or TPUs and those run by App Engine flexible, Dataflow or GKE [3 idle VM], and the idle cluster recommender covers Standard clusters only. Find the candidates in sections 4 to 6 through SKUs and each service's own usage views.
7. **SKU-7** **Look for charges filed under another service or project.** Security Command Center's scanning traffic: "These indirect charges are not identified in billing as being associated with Security Command Center or its services" [12 pricing]. Customer-managed keys: "All billable items are billed to the project that owns the key, even for CMEK keys that operate on a resource owned by another project" [14 KMS pricing]. Features switched on by an integration: "If you see Dataplex Premium Processing Unit charges in your billing export and your team isn't actively using Dataplex for data discovery, lineage, or governance, audit which APIs are enabled and whether any integrations turned them on" [7 BigQuery costs].
8. **SKU-8** **Turn on cost anomaly detection.** It reports "spikes or deviations in usage costs that differ from your expected spend, when compared to historical spending patterns" [2 anomalies]. It needs history, so it will not catch the first month of a new project.
9. **SKU-9** **Use Cloud Asset Inventory for a cross-project list, knowing it is partial.** "Not all resources can be searched" [5 asset search].

Audit commands:

```sh
# Cost by service and SKU for one month, from the standard billing export.
# EXPORT_TABLE is PROJECT.DATASET.gcp_billing_export_v1_<BILLING_ACCOUNT_ID>.
bq query --use_legacy_sql=false --maximum_bytes_billed=10000000000 "
  SELECT service.description AS service, sku.description AS sku,
         ROUND(SUM(cost), 2) AS cost
  FROM \`$EXPORT_TABLE\`
  WHERE usage_start_time >= TIMESTAMP('2026-10-01')
    AND usage_start_time <  TIMESTAMP('2026-11-01')
  GROUP BY service, sku ORDER BY cost DESC LIMIT 50"

# The same by project: add project.id to the SELECT and GROUP BY lists.

# Projects on a billing account, and its budgets.
gcloud billing projects list --billing-account="$BILLING_ACCOUNT"
gcloud billing budgets list --billing-account="$BILLING_ACCOUNT"

# Idle recommendations for one project and zone. Repeat per recommender ID and location.
gcloud recommender recommendations list --project="$PROJECT" --location="$ZONE" \
  --recommender=google.compute.instance.IdleResourceRecommender \
  --format='table(primaryImpact.costProjection.cost.units, recommenderSubtype, description)'

# One resource type across an organization.
gcloud asset search-all-resources --scope="organizations/$ORG_ID" \
  --asset-types=compute.googleapis.com/Address \
  --format='table(project, location, state, name)'
```

## 2. Proving that something is unused

The general rules are `PROOF-1` to `PROOF-11` in [aws-cost-rules.md](aws-cost-rules.md): look over a full business cycle, write down what the evidence cannot see, and restrict access before you delete. These add the Google Cloud evidence sources.

1. **EVIDENCE-1** **State the recommender's criterion and window in the finding.** The published criteria are below. The one for VMs is not a number: "If CPU and network usage are below predefined thresholds, the Recommender classifies the VM as idle." "Google designs the default thresholds so that if monitoring agents generate the majority of CPU and network usage, then your VM is classified as idle" [3 idle VM].

   | Resource | Recommender ID | Criterion | Window |
   |---|---|---|---|
   | VM [3 idle VM] | `google.compute.instance.IdleResourceRecommender` | CPU and network below unpublished thresholds | 14 days |
   | Disk, address, image [3 idle resources] | `google.compute.disk.IdleResourceRecommender`, `google.compute.address.IdleResourceRecommender`, `google.compute.image.IdleResourceRecommender` | Not attached to anything; for an image, not used to create a disk | 15 days |
   | Reservation [3 reservations] | `google.compute.IdleResourceRecommender` | Accrues cost with no consuming resource | 7 days |
   | Cloud SQL instance [20 idle] | `google.cloudsql.instance.IdleRecommender` | Activity below an unpublished threshold; primary instances only | 30 days |
   | GKE Standard cluster [19 idle clusters] | `google.container.DiagnosisRecommender` | CPU under 7% in every hour, or no workload Pods, or no nodes | 30 days |
   | Project [3 unattended projects] | `google.resourcemanager.projectUtilization.Recommender` | Low usage relative to other projects in the organization | 30 days |

2. **EVIDENCE-2** **Do not act on one recommendation alone.** "A single insight is not a reliable indicator for a project to be considered as unattended" [3 unattended projects]. Standby capacity looks idle: "For example, a cluster might be intentionally idle if its purpose is to maintain failover capacity" [19 idle clusters]. Some flags are simply wrong, as with bring-your-own addresses: "You can ignore such recommendations, since you're not charged for idle BYOIP addresses" [3 idle resources].
3. **EVIDENCE-3** **Use Admin Activity audit logs to see who created or changed a resource.** "Admin Activity audit logs are always written; you can't configure, exclude, or disable them" [5 audit logs]. They are kept for 400 days in the `_Required` bucket [5 quotas].
4. **EVIDENCE-4** **Do not read missing Data Access logs as proof that nothing reads the data.** "Except for BigQuery, Data Access audit logs are disabled by default because they can generate large volumes of data." Public access leaves no trail at all: "Resources that can be accessed without logging into a Google Cloud account, Google Workspace, Cloud Identity, or Drive Enterprise account don't generate audit logs" [5 audit logs].
5. **EVIDENCE-5** **For service accounts and keys, cross-check two sources.** "Cross reference Activity Analyzer results with Cloud Monitoring service account usage metrics before you disable or delete a service account" [5 Activity Analyzer].
6. **EVIDENCE-6** **For metrics, use Cloud Monitoring's own definition of unused, across the whole metrics scope.** Unused metrics "are active metrics that have not been queried in the last 30 days and are not used in a custom dashboard or alerting policy". The check is per project: "metrics listed with no alerting policies or custom dashboards might have alerting policies or custom dashboards in another project in your metrics scope" [11 metrics management].
7. **EVIDENCE-7** **For BigQuery tables, combine job history with storage metadata, and state the window.** The `INFORMATION_SCHEMA.JOBS` view "displays running jobs along with job history for the past 180 days" [18 JOBS]. A table read once a year will look unused in it.

Audit commands:

```sh
# Who created or changed a resource? Admin Activity log, up to 400 days back.
gcloud logging read \
  "logName:\"cloudaudit.googleapis.com%2Factivity\" AND protoPayload.resourceName:\"$RESOURCE\"" \
  --project="$PROJECT" --freshness=400d --limit=20 \
  --format='table(timestamp, protoPayload.authenticationInfo.principalEmail, protoPayload.methodName)'

# When did each service account last authenticate?
gcloud policy-intelligence query-activity --project="$PROJECT" \
  --activity-type=serviceAccountLastAuthentication

# The insight behind an idle-disk recommendation, with its observation period.
gcloud recommender insights list --project="$PROJECT" --location="$ZONE" \
  --insight-type=google.compute.disk.IdleResourceInsight
```

## 3. Removing it safely

The general rules are `CUT-1` to `CUT-8` in [aws-cost-rules.md](aws-cost-rules.md). These add the Google Cloud specifics.

1. **RETIRE-1** **Snapshot before you delete compute.** "Deleting instances gets rid of the underlying disk(s) and all of its data. One best practice is to take a snapshot of the instance before deleting it" [6 Best practices]. For a detached disk, snapshot-then-delete is the recommender's own suggestion [3 idle resources].
2. **RETIRE-2** **Use the project recovery window, and do not rely on it for data.** "After 30 days, the project and all its resources are permanently deleted and can't be recovered." Some services delete sooner: "These might not be fully recoverable even if the project is restored." Billing does not stop at once: "Projects may continue to incur charges until the current billing cycle ends" [5 delete projects].
3. **RETIRE-3** **Know which steps cannot be undone.** Snapshots: "Deleting an archive snapshot is irreversible. You can't recover deleted archive snapshots" [4 snapshots]. Logs: "Logs can't be recovered after the applicable retention period ends" [10 buckets]. Objects: "Note that once you disable soft delete, your deleted data cannot be recovered, including accidental or malicious deletions" [16 disable soft delete]. Keys: "After a key is destroyed, data that was encrypted with the key version can't be decrypted" [14 KMS destroy]. Secrets: "Destroying a secret version is a permanent action" [14 secrets destroy].
4. **RETIRE-4** **Choose the reversible form of each action.** Stop before you delete. Pause before you remove: "As long as a scan configuration is paused, Sensitive Data Protection doesn't generate any new profiles under that configuration" [14 SDP scan configs]. Preview before you apply: with registry cleanup policies "you can preview changes with a dry run before applying them" [17]. Use built-in grace periods: "If you shorten the retention period of a log bucket, then there is a seven-day grace period in which expired logs aren't deleted" [9].
5. **RETIRE-5** **Remove what a deletion leaves behind.** Disks and addresses: "If you preserve any resources that are attached to the compute instance, such as disks or external IP addresses, then you continue to pay for those resources until you delete them" [4 delete instance]. Snapshots: "Standard and archive snapshots aren't deleted with the source disk" [4 snapshots]. Reservations: "Canceling or allowing a slot commitment to expire doesn't delete or de-provision the associated reservations or assignments" [18 reservations]. A Composer environment's storage bucket: "This bucket persists unless manually deleted" [21 Composer pricing].
6. **RETIRE-6** **Check that the action actually stops the charge.** "An endpoint needs to be deleted in order to stop charges associated with Cloud IDS" [13 IDS configure]. A stopped Cloud SQL instance still pays: "The instance data is unaffected, and charges for storage and IP addresses continue to apply" [20 start and stop]. Disabling is not destroying: a key version that is disabled or scheduled for destruction still counts as active and is billed [14 KMS pricing], while "Destroyed key versions are not billed resources" [14 KMS destroy]. Then confirm in the bill after the lag in `SKU-4`.

## 4. Cloud Logging and audit logs

Cloud Logging charges once for each GiB written to a log bucket: $0.50 per GiB after the first 50 GiB per project each month, with 30 days of retention included. Vended network logs are $0.25 per GiB, on top of the charge for generating them (`SINK-6`). Retention past 30 days is "$0.01 per GiB per month for logs retained more than 30 days; billed monthly according to retention" [9]. The `_Required` bucket, which holds Admin Activity audit logs, is free.

1. **SINK-1** *(duplicate)* **Store each log entry once.** Google's example: "if a log entry is routed to three log buckets that are in the same project, then that project is charged three times for the log entry" [9]. It happens without anyone intending it: "When a resource receives a log entry, every log sink in that resource independently evaluates it. As a result, multiple log sinks can route the same log entry" [10 routing]. "The most obvious way to reduce your log volume is not to send the same logs to multiple storage destinations" [6 Logging costs].
2. **SINK-2** *(duplicate)* **Do not copy free audit logs into paid buckets without a reason.** "If you route copies of logs that are automatically stored in the _Required bucket to another log bucket, then storage and retention pricing applies" [9]. A central audit bucket is a good reason; a second copy left in each project's `_Default` bucket is not.
3. **SINK-3** *(overscope)* **Rank log sources by the billing metric, not by log bytes.** The metric to use is `logging.googleapis.com/billing/bytes_ingested`; the similar "Log bytes" metric is computed differently and is not a billing metric [10 estimating bills]. The usual causes are defaults and verbosity: someone creates "a new HTTP load balancer without disabling the default configuration of streaming its access logs. Next thing you know, your Logging usage increases 100x with costs increasing at a similar pace" [7 Logging usage].
4. **SINK-4** *(overscope)* **Exclude logs nobody reads, after checking what exclusion loses.** "Excluded log entries aren't streamed to your log buckets and they don't count against your storage allotment" [10 optimize]. What you lose: "Excluded log entries aren't available in the Logs Explorer or in Error Reporting" [10 GKE exclusions]. It is not reversible for past entries: "Log sinks can't retroactively route log entries" [10 routing]. Counters survive: "User-defined log-based metrics are calculated from both included and excluded logs" [10 log-based metrics].
5. **SINK-5** *(overscope)* **Scope Data Access audit logs deliberately, at the level where they were enabled.** "Data Access audit log volume can be large. Enabling Data Access logs might result in charges to your Google Cloud project for additional log usage." They are inherited: "You can't disable a Data Access audit log that was enabled in a parent organization or folder." Exemptions can backfire: "If you add an exempted principal to a service for an audit log type, then this enables the audit log type even if it was previously disabled" [5 Data Access]. Google's own guidance cuts both ways: "you can probably exclude Data Access audit logs in development projects", but "Data Access audit logs help Google Support troubleshoot issues with your account. Therefore, we recommend enabling Data Access audit logs when possible" [5 audit best practices]. They are also the only record of reads (`EVIDENCE-4`), so agree the scope with the security owner.
6. **SINK-6** *(overscope)* **Reduce network logs at the source; excluding them later does not stop the generation charge.** "The Networking Telemetry charges apply to all Network Telemetry logs irrespective of the destination, including the default option of storing these logs in Cloud Logging." "If you send and then exclude your logs from Cloud Logging, the Network Telemetry charges apply" [15 network pricing]. So lower the sampling rate or turn the log off on the subnet, gateway or backend. Check each configuration, because defaults differ: "For configurations created with the Compute Engine API, 50% of log entries are kept by default" [15 flow logs]. Load balancer logs have a second lever: "Optional fields can be omitted to save storage costs" [15 load balancer logging]. Flow logs are a baseline source for security investigations (`LOG-9`).
7. **SINK-7** *(retention)* **Leave retention alone unless it is long; ingestion is the bill.** "There's no need to switch between hot and cold storage in Cloud Logging; doubling the default amount of retention only increases the cost by 2%" [6 Logging costs]. Shortening retention is a deletion (`RETIRE-3`).
8. **SINK-8** *(overscope)* **Count the destination's charges and log-based metrics.** "Cloud Logging doesn't charge to route log entries to the listed destinations. However, you might be charged when log entries are received by a destination" [10 optimize]. "User-defined logs-based metrics are a class of Cloud Monitoring custom metrics and are chargeable" [9].
9. **SINK-9** *(overscope)* **Check Policy Denied logs in noisy projects.** "Policy Denied audit logs are generated by default and your Google Cloud project is charged for log storage" [5 audit logs]. They can be excluded, not disabled, and a spike in them is itself a signal worth reading first.

Audit commands:

```sh
# Sinks and their exclusions; buckets and their retention.
gcloud logging sinks list --project="$PROJECT" --format='table(name, destination, filter)'
gcloud logging buckets list --project="$PROJECT" \
  --format='table(name, retentionDays, lifecycleState, analyticsEnabled)'

# Which Data Access logs are enabled here. Check the folder and organization policies too.
gcloud projects get-iam-policy "$PROJECT" --format='yaml(auditConfigs)'

# User-defined log-based metrics. Subnets with flow logs and their sampling rate.
gcloud logging metrics list --project="$PROJECT" --format='value(name)'
gcloud compute networks subnets list --project="$PROJECT" \
  --format='table(name, region.basename(), enableFlowLogs, logConfig.flowSampling)'
```

## 5. Cloud Monitoring and Cloud Trace

Metrics from Google Cloud services are free: "Metric data from Google Cloud and Knative isn't chargeable" [9]. The bill comes from agent, custom and Prometheus metrics, from uptime checks, from API reads by outside tools, and from trace spans.

1. **METRIC-1** *(orphan)* **Stop collecting metrics that nothing reads.** The Metrics Management page lists them (`EVIDENCE-6`). An exclusion rule stops the charge whatever the source: "Excluded metrics are not billed. Exclusion rules apply regardless of the source of the metric" [11 metrics management]. The feature is in Preview, and excluded data is not kept, so prefer fixing the collector where you can.
2. **METRIC-2** *(overscope)* **Lengthen the scrape interval before you drop metrics.** "Changing a 10-second sampling period to a 60-second sampling period can reduce your sample volume by 83%" [11 Prometheus costs]. You keep every series and lose time resolution.
3. **METRIC-3** *(overscope)* **Filter what default exporters send.** "A fresh three-node cluster using the kube-prometheus project sends approximately 900 samples per second to Managed Service for Prometheus." Do not use a hard limit as the filter: "Any samples over the limit are dropped, and it can be very hard to diagnose issues caused by exceeding the limit" [11 Prometheus costs]. The documented alternative keeps the data: "Keep high-cardinality, low-value data local" [10 optimize].
4. **METRIC-4** *(add-on)* **Review the paid GKE metric packages; leave the free one on.** "Cloud Monitoring does not charge for the ingestion of GKE system metrics." The others are optional: "You might want to disable certain packages to reduce costs or if you are using an alternate mechanism for collecting the metrics, like Google Cloud Managed Service for Prometheus and an exporter" [11 GKE metrics]. One is on without a decision: "Starting with version 1.29.2-gke.2000 for GKE Standard clusters and version 1.27.4-gke.900 for GKE Autopilot clusters, the Kube state metrics package is enabled by default" [11 kube state metrics].
5. **METRIC-5** *(orphan)* **Delete uptime checks for retired targets, and trim regions on the rest.** "We recommend that you delete an uptime check when you turn down the service or resource it monitors" [11 uptime manage]. Regions multiply the count: "A check that executes in three regions counts as three executions" [9]. There is a floor: "An uptime check must have at least three checkers" [11 uptime checks]. The price is $0.30 per 1,000 executions beyond a free allotment [9]. Deleting a check in the console also deletes its alerting policies [11 uptime manage].
6. **METRIC-6** *(overscope)* **Sample traces in the sender.** "Cloud Trace doesn't support tail-based sampling; sampling decisions must be made in the components that send data to Cloud Trace" [11 trace sampling]. "For high-traffic systems, most customers can sample at 1 in 1,000 transactions, or even 1 in 10,000 transactions, and still have enough information for performance analysis" [10 optimize].
7. **METRIC-7** *(path)* **Find outside tools that read the Monitoring API.** "The Cloud Monitoring API can be invoked indirectly. For example, Google Cloud CLI commands, client libraries, and third-party tools like Grafana might issue read API commands" [9]. Reads are billed per time series returned; views in the Google Cloud console are not.
8. **METRIC-8** *(overscope)* **Consolidate alerting policies before alerting is billed.** The pricing page says alerting charges start no sooner than September 1, 2027. The planned price: "The charge for each metric reference is $0.35 per month. To stop being charged for a metric reference, you must modify, delete, or disable the alerting policy" [9]. The guidance: "when possible, use one alerting policy to monitor multiple resources instead of creating one alerting policy for each resource" [11 alerting costs].

Audit commands:

```sh
gcloud monitoring uptime list-configs --project="$PROJECT" \
  --format='table(displayName, period, selectedRegions)'
gcloud monitoring policies list --project="$PROJECT" --format='table(displayName, enabled)'
gcloud container clusters list --project="$PROJECT" \
  --format='table(name, location, monitoringConfig.componentConfig.enableComponents)'
```

## 6. Security services

Every rule here needs the security owner's agreement and a statement of what is lost. The documentation states the loss for each tier; quote it in the finding.

1. **POSTURE-1** *(add-on)* **Know every Security Command Center activation, at both levels, before a subscription ends.** "As soon as a subscription for an organization-level activation expires, any project-level activations that were set up before the expiration become active and start incurring charges" [12 pricing]. Pay-as-you-go Premium is metered on your use of other services, for example $0.0071 per vCPU-hour of Compute Engine at project level [12 pricing]. A downgrade is a real loss: "You lose access to Premium tier services and features. Verify that your organization's security risk profile isn't negatively affected before you make this change" [12 modify tier]. It can be undone for a while: "If you re-activate the higher tier within this 30-day window, Security Command Center restores your configurations. After 30 days, they are permanently deleted" [12 data retention].
2. **POSTURE-2** *(add-on)* **Check for accidental Cloud Armor Enterprise enrollment.** "If you create a hierarchical security policy in a project that isn't enrolled in Cloud Armor Enterprise, your project is automatically enrolled in Cloud Armor Enterprise Paygo" [13 Armor pricing]. That tier is $200 a month per project plus a fee per protected resource [13 Armor Enterprise]. Unenrolling has a cost of its own: "any security policies that use rules with Cloud Armor Enterprise-exclusive features (advanced rules) become frozen" [13 Armor Enterprise]. The project's tier is the `cloudArmorTier` field of `gcloud compute project-info describe`.
3. **POSTURE-3** *(add-on)* **Decide on Cloud Armor Enterprise Annual before it renews.** "A Cloud Armor Enterprise Annual subscription is a one-year commitment that's renewed automatically. To prevent renewal at the end of the one-year term, you must disable automatic renewal" [13 Armor setup]. The fee is $3,000 a month per billing account, and leaving the annual tier gives up DDoS bill protection and DDoS response support [13 Armor Enterprise].
4. **POSTURE-4** *(idle)* **Delete intrusion-detection and firewall endpoints that inspect nothing.** A Cloud IDS endpoint is billed per hour while it exists, about $1.50 [13 IDS pricing], and only deletion stops it (`RETIRE-6`). A Cloud NGFW Enterprise endpoint is similar: "You are charged on an hourly basis for each firewall endpoint that is deployed in your organization" [13 NGFW pricing]. What you lose is stated plainly. "Cloud IDS detects and alerts on threats, but it does not take action to prevent attacks or repair damage" [13 IDS overview]. "If you don't attach a firewall endpoint to a VPC network in a specific zone, Cloud NGFW does not perform Layer 7 inspection on the workload traffic for that zone" [13 NGFW endpoints].
5. **POSTURE-5** *(overscope)* **Scope Sensitive Data Protection discovery, and pause before you delete.** Discovery keeps scanning: "After the initial scan, Sensitive Data Protection continuously monitors the profiled resource. Data added in the resource is automatically profiled shortly after it is added" [14 SDP discovery]. It also adds to another bill: "When you profile Cloud Storage data, Cloud Storage charges apply regardless of your pricing mode." Subscriptions are sticky: "You can't delete or reduce units of a monthly subscription during the first month" [14 SDP pricing].
6. **POSTURE-6** *(overscope)* **Scope container vulnerability scanning per repository.** "When you enable the Container Scanning API, billing begins immediately" [14 scanning pricing]. "To lower costs and reduce noise in scanning findings, you can disable scanning on individual repositories." The blunt option loses everything: "When you disable the Container Scanning API, scanning stops for all repositories in your project" [14 scanning setup].
7. **POSTURE-7** *(orphan)* **Destroy unused secret and key versions only after disabling them and watching, and stop the rotation that mints more.** Disabled versions are still billed (`RETIRE-6`), so disabling is the test, not the saving. Destruction is final (`RETIRE-3`). "If you don't disable automatic rotation, new key versions continue to be created on schedule" [14 KMS destroy]. At about $0.06 per version per month [14 secrets pricing], apply `SPEND-4` before spending time here.

Audit commands:

```sh
gcloud compute project-info describe --project="$PROJECT" --format='value(cloudArmorTier)'
gcloud ids endpoints list --project="$PROJECT" --format='table(name, network, state, createTime)'
gcloud services list --enabled --project="$PROJECT" \
  --filter='config.name:(containerscanning.googleapis.com ondemandscanning.googleapis.com)'
gcloud asset search-all-resources --scope="projects/$PROJECT" \
  --asset-types=cloudkms.googleapis.com/CryptoKeyVersion --format='table(state, name)'
gcloud secrets list --project="$PROJECT" --format='value(name)'
```

## 7. Network paths

1. **EGRESS-1** *(orphan)* **Release reserved addresses that are attached to nothing.** "If you reserve a static external IP address and do not assign it to a resource such as a VM instance or a forwarding rule, you are charged at a higher rate than for static and ephemeral external IP addresses that are in use" [15 network pricing]. In the first US region shown that is $0.01 an hour unused against $0.005 in use. Releasing is not always reversible, because someone else may take the address.
2. **EGRESS-2** *(overscope)* **Do not give every VM an external address by default.** New VMs get one unless you say otherwise (`THRIFT-5`), each billed while in use. External addresses also change the transfer price: "All traffic to and from external IPv4 addresses leaves the zone - regardless of the destination" [15 network pricing], so two VMs in one zone pay inter-zone rates to talk over them. A VM without one needs Cloud NAT to reach the internet, which has its own meter (`EGRESS-3`).
3. **EGRESS-3** *(path)* **Send Google API traffic over Private Google Access, and size Cloud NAT by what is left.** A Public NAT gateway bills per VM-hour, capped at 32 VMs, plus $0.045 per GiB processed in each direction [15 NAT pricing]. Traffic to Google APIs does not take that route: a Cloud NAT "gateway never performs NAT for traffic sent to the select external IP addresses for Google APIs and services" [15 NAT interactions]. Private Google Access is a per-subnet setting, and VMs with only internal addresses depend on it: "If you disable Private Google Access, the VM instances can no longer reach Google APIs and services; they can only send traffic within the VPC network" [15 Private Google Access]. Check the NAT data-processing SKU before and after any change.
4. **EGRESS-4** *(path)* **Choose the network tier deliberately.** Premium is the default (`THRIFT-5`). "Use Premium Tier to optimize for performance, and use Standard Tier to optimize for cost." Standard is regional, has a lower availability commitment, and switching is visible to clients: "If you change the tier of an instance with an ephemeral IP address, the IP address of the instance changes as well" [15 tiers].
5. **EGRESS-5** *(orphan)* **Delete forwarding rules and load balancers that front nothing.** "Google Cloud charges for forwarding rules whether they are created for load balancing or other uses, such as Packet Mirroring" [15 load balancer pricing]. An internal Application Load Balancer has a floor: "These proxy instances are allocated even if the load balancer handles no traffic" [15 network pricing].
6. **EGRESS-6** *(path)* **Keep chatty traffic in one zone on internal addresses, where availability allows.** Traffic between zones in a region is billed per GiB; within a zone on internal addresses it is free [15 network pricing]. For clusters that do not need zone redundancy: "For non-production environments, the best practice for cost saving is to deploy single-zone clusters" [19 cost best practices].

Audit commands:

```sh
gcloud compute addresses list --project="$PROJECT" --filter='status=RESERVED' \
  --format='table(name, region.basename(), address, addressType)'
gcloud compute instances list --project="$PROJECT" \
  --format='table(name, zone.basename(), status, networkInterfaces[0].accessConfigs[0].natIP)'
gcloud compute networks subnets list --project="$PROJECT" \
  --format='table(name, region.basename(), privateIpGoogleAccess)'
gcloud compute routers list --project="$PROJECT" --format='table(name, region.basename())'
gcloud compute routers nats list --project="$PROJECT" --router="$ROUTER" --region="$REGION"
gcloud compute forwarding-rules list --project="$PROJECT" \
  --format='table(name, loadBalancingScheme, IPAddress, target.basename(), backendService.basename())'
```

## 8. Retention

1. **EXPIRE-1** *(retention)* **Decide soft delete bucket by bucket; it is on by default.** "Soft-deleted objects continue to accrue storage charges until their retention period expires and they're permanently deleted." "If a bucket primarily contains short-lived, temporary objects, enabling soft delete on the bucket can result in significantly increased storage costs" [16 soft delete]. Google's own example: "an object deleted after an hour would be billed for the one hour the object was live, plus seven days of soft delete usage" [6 Soft delete]. The recommender's test for turning it off: "Buckets whose soft delete costs equate to over 50% of your total Cloud Storage costs per month" [16 soft delete recommender]. Turning it off with `gcloud storage buckets update --clear-soft-delete` removes the safety net (`RETIRE-3`), so keep it on buckets that hold data you could not rebuild.
2. **EXPIRE-2** *(retention)* **Pair Object Versioning with a lifecycle rule.** "There is no default limit on the number of object versions you can have" [16 versioning]. Old versions cost the same as live data: "Data storage charges apply in the same way to live objects, noncurrent objects, and soft-deleted objects" [16 pricing].
3. **EXPIRE-3** *(retention)* **Abort incomplete multipart uploads with a lifecycle rule.** "There is no limit to how long a multipart upload and its uploaded parts can remain unfinished or idle in a bucket" [16 multipart]. The `AbortIncompleteMultipartUpload` lifecycle action removes them [16 lifecycle].
4. **EXPIRE-4** *(path)* **Move data to a colder class only if it will stay there.** "You can delete, replace, or move an object before it has been stored for the minimum duration, but at the time you delete, replace, or move the object, you are charged as if the object was stored for the minimum duration." Automatic tiering is itself a paid feature: "Buckets that have Autoclass enabled incur a fee of $0.0025 for every 1000 objects stored for 30 days within them" [16 pricing].
5. **EXPIRE-5** *(add-on)* **Watch the Storage Intelligence trial.** "The Trial tier defaults to the Standard tier at the end of the 30-day period & charges associated with the Standard tier will begin to accrue" [16 pricing].
6. **EXPIRE-6** *(retention)* **Give snapshot schedules a retention policy that still applies after the disk is gone.** By default, "if the source disk is deleted, the auto-generated snapshot for that disk is retained indefinitely" [4 snapshot schedules]. Archive snapshots have a floor: "Archive snapshots are billed for a minimum of 90 days of storage, and also billed for retrieval charges when used to create a disk" [4 disk pricing].
7. **EXPIRE-7** *(retention)* **Add cleanup policies to Artifact Registry, starting with a dry run.** See `RETIRE-4` [17]. A policy with only keep rules deletes nothing, so it needs a delete rule to save anything.
8. **EXPIRE-8** *(retention)* **Set default table and partition expiration on scratch datasets.** Without one, "the table never expires" [18 dataset properties]. Partitions behave the same way: "If you don't specify any partition expiration (on the table or dataset), then partitions never expire." Lowering an expiration deletes at once: "Existing partitions expire immediately if they are older than the new expiration time" [18 partitions].
9. **EXPIRE-9** *(path)* **Choose the BigQuery storage billing model per dataset from measured sizes.** "If you don't specify a storage billing model when you create a dataset, it defaults to using logical storage billing" [18 datasets]. Physical billing charges compressed bytes at a higher rate, and adds what logical billing hides: "Time travel and fail-safe storage are charged at the active physical storage rate" [18 time travel]. One customer deleted a large table and "unknowingly paid the active storage rate, leading to an unexpectedly-large storage bill" [7 Time travel]. Tables that are rewritten often are the bad case: "If you overwrite a table frequently, you will incur additional storage charges" [18 costs]. The choice is slow to reverse: "If you change a dataset's storage billing model, you must wait 14 days before you can change the storage billing model again" [18 datasets]. The `TABLE_STORAGE` view has the logical, physical, time-travel and fail-safe byte counts to compare [18 TABLE_STORAGE].

Audit commands:

```sh
# Buckets with their soft delete window, versioning and class.
gcloud storage buckets list --project="$PROJECT" --raw \
  --format='table(name, softDeletePolicy.retentionDurationSeconds, versioning.enabled, storageClass)'

# Snapshots, oldest first. Snapshot schedules and what they do when the disk is deleted.
gcloud compute snapshots list --project="$PROJECT" --sort-by=creationTimestamp \
  --format='table(creationTimestamp, storageBytes, snapshotType, name, sourceDisk.basename())'
gcloud compute resource-policies list --project="$PROJECT" \
  --format='table(name, snapshotSchedulePolicy.retentionPolicy.maxRetentionDays, snapshotSchedulePolicy.retentionPolicy.onSourceDiskDelete)'

# Registries and whether a cleanup policy is live or still in dry run.
gcloud artifacts repositories list --project="$PROJECT" \
  --format='table(name, format, sizeBytes, cleanupPolicyDryRun)'

# BigQuery storage by table, with the bytes that only physical billing charges for.
bq query --use_legacy_sql=false --maximum_bytes_billed=1000000000 "
  SELECT table_schema, table_name, total_logical_bytes, total_physical_bytes,
         time_travel_physical_bytes, fail_safe_physical_bytes
  FROM \`region-us\`.INFORMATION_SCHEMA.TABLE_STORAGE
  ORDER BY total_physical_bytes DESC LIMIT 50"
```

## 9. BigQuery compute

1. **QUERY-1** *(overscope)* **Select only the columns you need; `LIMIT` does not cut the bill.** "When you run a query, you're charged according to the data processed in the columns you select, even if you set an explicit LIMIT on the results" [18 pricing].
2. **QUERY-2** *(overscope)* **Cap queries and projects.** Per query, set maximum bytes billed: "If the number of estimated bytes is beyond the limit, then the query fails without incurring a charge." Per project and user, set quotas: "When you use the on-demand pricing model, the only way to restrict costs is to configure project-level or user-level daily quotas" [18 costs]. The defaults are generous, and the cap is soft: "The custom quotas feature provides an additional safeguard against excessive spending, but is not designed to strictly limit bytes processed" [18 quotas].
3. **QUERY-3** *(idle)* **Size reservation baselines to what runs all the time.** "The baseline is the minimum number of slots that will always be allocated to the reservation, and you will always be charged for them." Autoscaling bills capacity, not use: "You are charged for the number of scaled slots, not the number of slots used" [18 slots]. Reservations outlive their commitment (`RETIRE-5`), and commitments renew: "One operational hazard: slot commitments under Editions auto-renew by default" [7 BigQuery costs].
4. **QUERY-4** *(path)* **Check whether streaming inserts are needed.** From Google's 2020 guidance: "When optimizing your BigQuery costs, the first thing to do is check your bill and see if you are being charged for streaming inserts" [6 Best practices]. Look for the SKU; if the data is not needed within seconds, batch loading is the cheaper route.

Audit commands:

```sh
# Who spent the most on-demand bytes in the last 30 days.
bq query --use_legacy_sql=false --maximum_bytes_billed=1000000000 "
  SELECT user_email, COUNT(*) AS jobs, SUM(total_bytes_billed) AS bytes_billed
  FROM \`region-us\`.INFORMATION_SCHEMA.JOBS
  WHERE creation_time >= TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL 30 DAY)
    AND job_type = 'QUERY' AND statement_type != 'SCRIPT'
  GROUP BY user_email ORDER BY bytes_billed DESC LIMIT 25"
```

## 10. Idle and stopped resources

1. **STRAY-1** *(orphan)* **Snapshot and delete unattached disks.** Google's cost team wrote that "customers often forget about unattached (orphaned) persistent disk, or unused IP addresses. These accrue costs, even if they are not attached to a virtual machine instance" [6 Compute 2019]. The charge is for provisioned size: "When you have a 100 GB persistent disk in your project, you pay for the 100 GBs, no matter whether you use 20%, 70% or 100% of this space" [6 Compute part 1].
2. **STRAY-2** *(idle)* **Stop idle VMs, then decide about what they leave running.** "If you stop but do not delete an instance and its disks, you still pay for its disks" [3 idle VM apply]. See `THRIFT-6` and `RETIRE-1`.
3. **STRAY-3** *(idle)* **Stop or delete idle Cloud SQL instances after a backup.** Stopping keeps the storage and address charges (`RETIRE-6`). The recommender looks only at primary instances older than 30 days [20 idle].
4. **STRAY-4** *(idle)* **Delete clusters that run nothing.** "A flat cluster management fee of $0.10 per cluster per hour (charged in 1 second increments) applies to all GKE clusters irrespective of the mode of operation, cluster size, or topology." In Autopilot, broken workloads still bill: billed Pods include "Pods in error or retry loops (such as ImagePullBackOff or CrashLoopBackOff)" [19 pricing]. Check `EVIDENCE-2` first.
5. **STRAY-5** *(idle)* **Undeploy models that serve no predictions.** "You pay for each model deployed to an endpoint, even if no prediction is made. You must undeploy your model to stop incurring further charges" [21 Vertex AI pricing]. A scale-to-zero option exists in Preview: it "lets you automatically scale your model server deployments to zero replicas when there is no traffic, resulting in no billing during this time" [21 Vertex AI autoscaling]. For notebooks, idle shutdown helps but does not finish the job: "Disk storage charges still apply while your instance is shut down" [21 Workbench].
6. **STRAY-6** *(idle)* **Check Cloud Run minimum instances, tags and billing mode.** "Having revision-level minimum instances and traffic tags configured means that all tagged revisions are started and then kept active, even when there are no incoming requests" [21 Run min instances]. "If you choose instance-based billing, you are charged for the entire lifecycle of the instance" [21 Run billing]. Set a maximum instance count as well (`THRIFT-4`).
7. **STRAY-7** *(idle)* **Stop App Engine flexible versions that serve no traffic.** "Each active version must have at least one instance running, and the scaling type of a service/version controls how additional instances are created" [21 App Engine flexible].
8. **STRAY-8** *(idle)* **Delete Composer environments that schedule nothing.** The charge is for provisioned capacity, not for work done: "costs are charged for the environment's DCU value over time, DCU-hours" [21 Composer pricing]. The environment's bucket outlives it (`RETIRE-5`).
9. **STRAY-9** *(orphan)* **Review unattended projects, slowly.** "The unattended project recommender analyzes project usage over the last 30 days" [3 unattended projects]. Follow `EVIDENCE-2` and `RETIRE-2`.
10. **STRAY-10** *(idle)* **Find reservations that reserve capacity nobody uses.** The billing export marks "usage that was reserved through Zonal Reservations but not used" [2 standard export]. The recommender, in Preview, "considers reservations that accrue costs, but aren't associated with an active Compute Engine resource for the previous 7 days" [3 reservations].

Audit commands:

```sh
gcloud compute disks list --project="$PROJECT" --filter='-users:*' \
  --format='table(name, zone.basename(), sizeGb, type.basename(), lastDetachTimestamp)'
gcloud compute instances list --project="$PROJECT" --filter='status=TERMINATED' \
  --format='table(name, zone.basename(), lastStopTimestamp)'
gcloud sql instances list --project="$PROJECT" \
  --format='table(name, databaseVersion, state, settings.activationPolicy, settings.tier)'
gcloud container clusters list --project="$PROJECT" \
  --format='table(name, location, currentNodeCount, autopilot.enabled)'
gcloud run services list --project="$PROJECT" \
  --format='table(metadata.name, spec.template.metadata.annotations)'
gcloud ai endpoints list --project="$PROJECT" --region="$REGION" \
  --format='table(displayName, deployedModels[].displayName)'
gcloud app versions list --project="$PROJECT"
gcloud composer environments list --project="$PROJECT" --locations="$REGION" \
  --format='table(name, state, createTime)'
gcloud compute reservations list --project="$PROJECT" \
  --format='table(name, zone.basename(), specificReservation.count, specificReservation.inUseCount)'
```

## 11. Version surcharges

1. **VERSION-1** *(legacy)* **Upgrade GKE clusters before standard support ends.** The extended-support fee: "Priced at $0.50 per cluster per hour. The GKE extended period cluster management fee is in addition to the GKE cluster management fee at $0.10 per cluster per hour, for a total of $0.60 per cluster per hour." It starts only after standard support: "There is no additional charge for using the Extended release channel during the standard support period and you can upgrade to a minor version covered under the standard support period at any time" [19 pricing]. Staying off the Extended channel has its own effect: "at the end of standard support, or at the end of extended support for clusters enrolled in the Extended channel, GKE automatically upgrades clusters to the next supported minor version" [19 versioning]. Plan the upgrade either way.
2. **VERSION-2** *(legacy)* **Upgrade Cloud SQL major versions before extended support starts.** "An instance enters extended support when its major version reaches the Cloud SQL end of life (EOL) date, which is three months after the major version reaches its EOL by the developer community." It is automatic and additive: "When an instance is enrolled in extended support, you're charged for the cost of extended support in addition to the regular costs of the instance" [20 extended support]. In us-central1 the price is $0.07 per vCPU-hour for two years, then $0.14, and it doubles for high-availability instances [20 pricing]. Waiting does not avoid the upgrade: "When a major version is deprecated, Cloud SQL upgrades all deprecated major version instances to the default major version automatically" [20 extended support].

Audit commands:

```sh
gcloud container clusters list --project="$PROJECT" \
  --format='table(name, location, currentMasterVersion, releaseChannel.channel)'
gcloud sql instances list --project="$PROJECT" --format='table(name, databaseVersion, settings.tier)'
```

---

## Checklist for one billing account

1. Pull last month's cost by service and SKU from the billing export. Keep everything above your action threshold (`SKU-1`, `SPEND-4`).
2. For Cloud Logging, Cloud Monitoring and each security service, match SKUs to the rules in sections 4 to 6. No recommender covers them (`SKU-6`).
3. List the defaults that are on without a decision: soft delete, external addresses, Premium Tier, default metric packages (`THRIFT-5`).
4. Pull the idle recommendations for every project and location, and record each one's criterion and window (`SKU-5`, `EVIDENCE-1`).
5. For each candidate, find who created it in the Admin Activity log (`EVIDENCE-3`) and whether anything still depends on it (`EVIDENCE-2`, `EVIDENCE-4`).
6. Write each finding in the report shape, with cost, evidence, owner, undo and what is lost.
7. Remove in the reversible order (`CUT-1`, `RETIRE-4`), clear what the deletion leaves behind (`RETIRE-5`), and confirm the charge stopped (`RETIRE-6`).
8. Put limits on the meters that can run away: maximum instances, query quotas, budgets as alarms (`THRIFT-2`, `THRIFT-4`, `QUERY-2`).

---

## References

All pages were read on 2026-11-30. Google Cloud documentation pages show a "Last updated" date between 2026-11-10 and 2026-11-25 unless noted; pricing pages are undated. Google serves each documentation page as Markdown at the same URL with `.md.txt` appended.

**Principles**

1. Google Cloud Well-Architected Framework, cost optimization pillar (last reviewed 2026-10-28): https://docs.cloud.google.com/architecture/framework/cost-optimization. Principle pages are cited by short name.
    - value: https://docs.cloud.google.com/architecture/framework/cost-optimization/align-cloud-spending-business-value
    - culture: https://docs.cloud.google.com/architecture/framework/cost-optimization/foster-culture-cost-awareness
    - usage: https://docs.cloud.google.com/architecture/framework/cost-optimization/optimize-resource-usage
    - continuous: https://docs.cloud.google.com/architecture/framework/cost-optimization/optimize-continuously

**Finding and proving**

2. Cloud Billing documentation. Cited by page.
    - reports: https://docs.cloud.google.com/billing/docs/how-to/reports
    - export: https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery
    - export setup: https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-setup
    - export tables: https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-tables
    - standard export: https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-tables/standard-usage
    - detailed export: https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-tables/detailed-usage
    - budgets: https://docs.cloud.google.com/billing/docs/how-to/budgets
    - spend caps: https://docs.cloud.google.com/billing/docs/how-to/budgets-spend-caps
    - anomalies: https://docs.cloud.google.com/billing/docs/how-to/manage-anomalies
    - FinOps hub: https://docs.cloud.google.com/billing/docs/how-to/finops-hub
    - disable billing: https://docs.cloud.google.com/billing/docs/how-to/modify-project
    - billing cut-off: https://docs.cloud.google.com/billing/docs/how-to/disable-billing-with-notifications
3. Recommender documentation. Cited by page.
    - recommenders: https://docs.cloud.google.com/recommender/docs/recommenders
    - pricing: https://cloud.google.com/recommender/pricing
    - idle VM: https://docs.cloud.google.com/compute/docs/instances/idle-vm-recommendations-overview
    - idle VM apply: https://docs.cloud.google.com/compute/docs/instances/viewing-and-applying-idle-vm-recommendations
    - idle resources: https://docs.cloud.google.com/compute/docs/viewing-and-applying-idle-resources-recommendations
    - reservations: https://docs.cloud.google.com/compute/docs/instances/reservation-recommendations-overview
    - unattended projects: https://docs.cloud.google.com/recommender/docs/unattended-project-recommender
4. Compute Engine documentation and pricing. Cited by page.
    - lifecycle: https://docs.cloud.google.com/compute/docs/instances/instance-lifecycle
    - delete instance: https://docs.cloud.google.com/compute/docs/instances/deleting-instance
    - snapshots: https://docs.cloud.google.com/compute/docs/disks/snapshots
    - snapshot schedules: https://docs.cloud.google.com/compute/docs/disks/scheduled-snapshots
    - disk pricing: https://cloud.google.com/compute/disks-image-pricing
5. Cloud Audit Logs, Policy Intelligence, Resource Manager and Cloud Asset Inventory documentation. Cited by page.
    - audit logs: https://docs.cloud.google.com/logging/docs/audit
    - audit best practices: https://docs.cloud.google.com/logging/docs/audit/best-practices
    - Data Access: https://docs.cloud.google.com/logging/docs/audit/configure-data-access
    - quotas: https://docs.cloud.google.com/logging/quotas
    - Activity Analyzer: https://docs.cloud.google.com/policy-intelligence/docs/activity-analyzer-service-account-authentication
    - delete projects: https://docs.cloud.google.com/resource-manager/docs/delete-restore-projects
    - asset search: https://docs.cloud.google.com/asset-inventory/docs/search-resources

**Practitioners**

6. Google Cloud Blog, posts by Google staff. Cited by short name. Product names and prices in the older posts are out of date.
    - Best practices: "Best practices for optimizing your cloud costs" (2020-04-21): https://cloud.google.com/blog/topics/cost-management/best-practices-for-optimizing-your-cloud-costs
    - Compute 2019: "5 best practices for Compute Engine cost optimization" (2019-12-19): https://cloud.google.com/blog/products/compute/5-best-practices-compute-engine-cost-optimization
    - Compute part 1: "Five ways to save on Compute Engine costs" (2024-05-31): https://cloud.google.com/blog/products/compute/compute-engine-spend-optimization-part-1/
    - Compute part 2: "Five more ways to save on Compute Engine costs" (2024-06-14): https://cloud.google.com/blog/products/compute/compute-engine-spend-optimization-part-2/
    - Soft delete: "Managing Cloud Storage soft delete at scale" (2024-05-02): https://cloud.google.com/blog/products/storage-data-transfer/understanding-cloud-storages-new-soft-delete-feature/
    - Logging costs: "Four steps to managing your Cloud Logging costs on a budget" (2023-05-25): https://cloud.google.com/blog/products/devops-sre/cloud-logging-cost-management-best-practices
7. DoiT blog. Cited by short name.
    - Logging usage: "How to evaluate your Google Cloud Logging usage" (2021-06-18): https://www.doit.com/blog/how-to-evaluate-your-google-cloud-logging-usage
    - Time travel: "BigQuery time travel and fail-safe storage: Pitfalls and how to handle them" (2024-07-09): https://www.doit.com/blog/bigquery-time-travel-and-fail-safe-storage-pitfalls-and-how-to-handle-them
    - BigQuery costs: "BigQuery Cost Optimization: How to Cut Spend Without Hurting Performance" (2026-06-30): https://www.doit.com/blog/bigquery-cost-optimization
8. Milkie Way, "We Burnt $72K testing Firebase + Cloud Run and almost went Bankrupt" (2020-12-08). The original site did not respond, so each link is the Internet Archive copy that was read; the original URL is the part after `2026/`.
    - Part 1: https://web.archive.org/web/2026/https://blog.tomilkieway.com/72k-1/
    - Part 2: https://web.archive.org/web/2026/https://blog.tomilkieway.com/72k-2/

**Logging and monitoring**

9. Google Cloud Observability pricing: https://cloud.google.com/products/observability/pricing
10. Cloud Logging documentation. Cited by page.
    - optimize: "Optimize and monitor Google Cloud Observability costs": https://docs.cloud.google.com/stackdriver/docs/observability/pricing-optimize-and-monitor
    - estimating bills: https://docs.cloud.google.com/stackdriver/estimating-bills
    - routing: https://docs.cloud.google.com/logging/docs/routing/overview
    - buckets: https://docs.cloud.google.com/logging/docs/buckets
    - log-based metrics: https://docs.cloud.google.com/logging/docs/logs-based-metrics
    - GKE exclusions: "Control log ingestion": https://docs.cloud.google.com/kubernetes-engine/docs/how-to/exclude-logs
11. Cloud Monitoring, Managed Service for Prometheus and Cloud Trace documentation. Cited by page.
    - metrics management: https://docs.cloud.google.com/monitoring/docs/metrics-management
    - alerting costs: https://docs.cloud.google.com/monitoring/alerts/cost-control
    - Prometheus costs: https://docs.cloud.google.com/stackdriver/docs/managed-prometheus/cost-controls
    - uptime manage: https://docs.cloud.google.com/monitoring/uptime-checks/manage
    - uptime checks: https://docs.cloud.google.com/monitoring/uptime-checks
    - trace sampling: https://docs.cloud.google.com/trace/docs/trace-sampling
    - GKE metrics: https://docs.cloud.google.com/kubernetes-engine/docs/how-to/configure-metrics
    - kube state metrics: https://docs.cloud.google.com/kubernetes-engine/docs/how-to/kube-state-metrics

**Security services**

12. Security Command Center. Cited by page.
    - pricing: https://cloud.google.com/security-command-center/pricing
    - modify tier: https://docs.cloud.google.com/security-command-center/docs/modify-premium-tier
    - data retention: https://docs.cloud.google.com/security-command-center/docs/concepts-data-security-overview
13. Cloud Armor, Cloud IDS and Cloud Next Generation Firewall. Cited by page.
    - Armor pricing: https://cloud.google.com/armor/pricing
    - Armor Enterprise: https://docs.cloud.google.com/armor/docs/armor-enterprise-overview
    - Armor setup: https://docs.cloud.google.com/armor/docs/armor-enterprise-using
    - IDS pricing: https://cloud.google.com/intrusion-detection-system/pricing
    - IDS configure: https://docs.cloud.google.com/intrusion-detection-system/docs/configuring-ids
    - IDS overview: https://docs.cloud.google.com/intrusion-detection-system/docs/overview
    - NGFW pricing: https://cloud.google.com/firewall/pricing
    - NGFW endpoints: https://docs.cloud.google.com/firewall/docs/about-firewall-endpoints
14. Sensitive Data Protection, Artifact Analysis, Secret Manager and Cloud KMS. Cited by page.
    - SDP pricing: https://cloud.google.com/sensitive-data-protection/pricing
    - SDP scan configs: https://docs.cloud.google.com/sensitive-data-protection/docs/manage-scan-configurations
    - SDP discovery: https://docs.cloud.google.com/sensitive-data-protection/docs/data-profiles
    - scanning pricing: https://cloud.google.com/artifact-analysis/pricing
    - scanning setup: https://docs.cloud.google.com/artifact-analysis/docs/enable-automatic-scanning
    - secrets pricing: https://cloud.google.com/secret-manager/pricing
    - secrets destroy: https://docs.cloud.google.com/secret-manager/docs/destroy-secret-version
    - KMS pricing: https://cloud.google.com/kms/pricing
    - KMS destroy: https://docs.cloud.google.com/kms/docs/destroy-restore

**Network, storage and BigQuery**

15. Network pricing and documentation. Cited by page.
    - network pricing: https://cloud.google.com/vpc/network-pricing
    - NAT pricing: https://cloud.google.com/nat/pricing
    - NAT interactions: https://docs.cloud.google.com/nat/docs/nat-product-interactions
    - Private Google Access: https://docs.cloud.google.com/vpc/docs/private-google-access
    - tiers: https://docs.cloud.google.com/network-tiers/docs/overview
    - load balancer pricing: https://cloud.google.com/load-balancing/pricing
    - flow logs: https://docs.cloud.google.com/vpc/docs/flow-logs
    - load balancer logging: https://docs.cloud.google.com/load-balancing/docs/https/https-logging-monitoring
16. Cloud Storage documentation and pricing. Cited by page.
    - soft delete: https://docs.cloud.google.com/storage/docs/soft-delete
    - disable soft delete: https://docs.cloud.google.com/storage/docs/disable-soft-delete
    - soft delete recommender: https://docs.cloud.google.com/storage/docs/soft-delete-recommender
    - versioning: https://docs.cloud.google.com/storage/docs/object-versioning
    - multipart: https://docs.cloud.google.com/storage/docs/multipart-uploads
    - lifecycle: https://docs.cloud.google.com/storage/docs/lifecycle
    - pricing: https://cloud.google.com/storage/pricing
17. Artifact Registry, "Configure cleanup policies": https://docs.cloud.google.com/artifact-registry/docs/repositories/cleanup-policy
18. BigQuery documentation and pricing. Cited by page.
    - costs: "Estimate and control costs": https://docs.cloud.google.com/bigquery/docs/best-practices-costs
    - quotas: https://docs.cloud.google.com/bigquery/docs/custom-quotas
    - time travel: https://docs.cloud.google.com/bigquery/docs/time-travel
    - datasets: https://docs.cloud.google.com/bigquery/docs/datasets-intro
    - dataset properties: https://docs.cloud.google.com/bigquery/docs/updating-datasets
    - partitions: https://docs.cloud.google.com/bigquery/docs/managing-partitioned-tables
    - slots: https://docs.cloud.google.com/bigquery/docs/slots
    - reservations: https://docs.cloud.google.com/bigquery/docs/reservations-workload-management
    - pricing: https://cloud.google.com/bigquery/pricing
    - JOBS: https://docs.cloud.google.com/bigquery/docs/information-schema-jobs
    - TABLE_STORAGE: https://docs.cloud.google.com/bigquery/docs/information-schema-table-storage

**Compute platforms and versions**

19. Google Kubernetes Engine. Cited by page.
    - pricing: https://cloud.google.com/kubernetes-engine/pricing
    - versioning: https://docs.cloud.google.com/kubernetes-engine/versioning
    - idle clusters: https://docs.cloud.google.com/kubernetes-engine/docs/how-to/idle-clusters
    - cost best practices: "Best practices for running cost-optimized Kubernetes applications on GKE" (last reviewed 2024-09-11): https://docs.cloud.google.com/architecture/best-practices-for-running-cost-effective-kubernetes-applications-on-gke
20. Cloud SQL. Cited by page. The documentation pages read are the MySQL versions.
    - extended support: https://docs.cloud.google.com/sql/docs/mysql/extended-support
    - start and stop: https://docs.cloud.google.com/sql/docs/mysql/start-stop-restart-instance
    - idle: https://docs.cloud.google.com/sql/docs/mysql/recommender-sql-idle
    - pricing: https://cloud.google.com/sql/pricing
21. Cloud Run, App Engine, Vertex AI and Cloud Composer. Cited by page. Vertex AI and Cloud Composer pricing now redirect to pages under new product names.
    - Run min instances: https://docs.cloud.google.com/run/docs/configuring/min-instances
    - Run billing: https://docs.cloud.google.com/run/docs/configuring/billing-settings
    - App Engine flexible: https://docs.cloud.google.com/appengine/docs/flexible/how-instances-are-managed
    - Vertex AI pricing: https://cloud.google.com/vertex-ai/pricing
    - Vertex AI autoscaling: https://docs.cloud.google.com/vertex-ai/docs/predictions/autoscaling
    - Workbench: https://docs.cloud.google.com/vertex-ai/docs/workbench/instances/idle-shutdown
    - Composer pricing: https://cloud.google.com/composer/pricing
