//! A payload modelled on one pod of a mid-sized web service, for benchmarks
//! that should resemble a real scrape.
//!
//! The service has a populated resource and five scopes with the metrics that
//! HTTP servers and clients, database clients, processes, hosts and business
//! code usually export. Attribute names, units and bucket boundaries follow
//! the OpenTelemetry semantic conventions. Points list their attributes in no
//! particular order, some points of a metric have an attribute that others
//! lack, and a few label values need escaping.

// The generated numbers are small and never negative, so the casts between
// number types cannot truncate, wrap or lose a sign.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use opentelemetry::metrics::{Histogram, Meter, MeterProvider};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::reader::MetricReader;

use crate::reader::TestMetricsReader;

const ROUTES: [&str; 24] = [
    "/",
    "/healthz",
    "/api/v1/products",
    "/api/v1/products/{id}",
    "/api/v1/products/{id}/reviews",
    "/api/v1/cart",
    "/api/v1/cart/items",
    "/api/v1/cart/items/{id}",
    "/api/v1/checkout",
    "/api/v1/checkout/confirm",
    "/api/v1/orders",
    "/api/v1/orders/{id}",
    "/api/v1/orders/{id}/cancel",
    "/api/v1/customers/{id}",
    "/api/v1/customers/{id}/addresses",
    "/api/v1/payments/{id}",
    "/api/v1/payments/{id}/refund",
    "/api/v1/search",
    "/api/v1/recommendations",
    "/api/v1/inventory/{sku}",
    "/api/v1/shipping/rates",
    "/api/v1/coupons/{code}",
    "/auth/login",
    "/auth/refresh",
];

const USER_AGENTS: [&str; 10] = [
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:132.0) Gecko/20100101 Firefox/132.0",
    "okhttp/4.12.0",
    "python-requests/2.32.3",
    "curl/8.10.1",
    "Go-http-client/2.0",
    "ShopApp/412 CFNetwork/1568.100.1 Darwin/24.0.0",
    "Bot \"Probe\"\\1.0\nline two",
];

/// A fixed linear congruential generator, which keeps the payload reproducible.
struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 8
    }

    fn below(&mut self, bound: usize) -> usize {
        self.next() as usize % bound
    }

    /// A uniform value in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        f64::from(self.next()) / f64::from(1_u32 << 24)
    }

    /// A positive value whose logarithm is spread evenly around that of `median`.
    fn spread(&mut self, median: f64) -> f64 {
        median * (6.0 * (self.unit() - 0.5)).exp()
    }

    fn shuffled(&mut self, mut attributes: Vec<KeyValue>) -> Vec<KeyValue> {
        for i in (1..attributes.len()).rev() {
            attributes.swap(i, self.below(i + 1));
        }
        attributes
    }

    /// Whether an event with the given `percent` probability happens.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Records between `min` and `min + extra` observations around `median`.
fn observe(
    rng: &mut Lcg,
    histogram: &Histogram<f64>,
    attributes: &[KeyValue],
    median: f64,
    (min, extra): (usize, usize),
) {
    for _ in 0..min + rng.below(extra) {
        histogram.record(rng.spread(median), attributes);
    }
}

/// The metrics of one pod of a web service, as one scrape would see them.
pub fn make_service_metrics() -> ResourceMetrics {
    let reader = TestMetricsReader::default();
    let provider = SdkMeterProvider::builder()
        .with_resource(
            Resource::builder_empty()
                .with_attributes([
                    KeyValue::new("service.name", "checkout"),
                    KeyValue::new("service.namespace", "shop"),
                    KeyValue::new("service.version", "2026.12.3-4f1c2ab"),
                    KeyValue::new(
                        "service.instance.id",
                        "6f1d2c1e-8f3b-4a35-9b64-0d3a9f1e7c21",
                    ),
                    KeyValue::new("deployment.environment.name", "production"),
                    KeyValue::new("k8s.namespace.name", "shop-prod"),
                    KeyValue::new("k8s.pod.name", "checkout-7d9f8c6b5-x2k4q"),
                    KeyValue::new("host.name", "node-17.eu-central-1.internal"),
                    KeyValue::new("process.pid", 4217_i64),
                ])
                .build(),
        )
        .with_reader(reader.clone())
        .build();
    let scope = |name: &'static str, version: &'static str| {
        provider.meter_with_scope(
            InstrumentationScope::builder(name)
                .with_version(version)
                .with_schema_url("https://opentelemetry.io/schemas/1.34.0")
                .build(),
        )
    };
    let mut rng = Lcg(7);

    record_http_server(&scope("io.opentelemetry.http.server", "1.4.0"), &mut rng);
    record_http_client(&scope("io.opentelemetry.http.client", "1.4.0"), &mut rng);
    record_database(&scope("io.opentelemetry.db.client", "0.9.2"), &mut rng);
    record_host(&scope("io.opentelemetry.system", "0.12.0"), &mut rng);
    record_business(&scope("shop.checkout", "2026.12.3"), &mut rng);

    let mut metrics = ResourceMetrics::default();
    reader.collect(&mut metrics).unwrap();
    metrics
}

fn record_http_server(meter: &Meter, rng: &mut Lcg) {
    let duration = meter
        .f64_histogram("http.server.request.duration")
        .with_unit("s")
        .with_description("Duration of HTTP server requests.")
        .with_boundaries(vec![
            0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
        ])
        .build();
    let sizes = [128.0, 512.0, 2048.0, 8192.0, 32768.0, 131_072.0, 524_288.0];
    let request_size = meter
        .f64_histogram("http.server.request.body.size")
        .with_unit("By")
        .with_description("Size of HTTP server request bodies.")
        .with_boundaries(sizes.to_vec())
        .build();
    let response_size = meter
        .f64_histogram("http.server.response.body.size")
        .with_unit("By")
        .with_description("Size of HTTP server response bodies.")
        .with_boundaries(sizes.to_vec())
        .build();
    let active = meter
        .i64_up_down_counter("http.server.active_requests")
        .with_unit("{request}")
        .with_description("Number of active HTTP server requests.")
        .build();

    for (r, route) in ROUTES.iter().enumerate() {
        let methods: &[&str] = if r % 3 == 0 {
            &["GET", "POST"]
        } else {
            &["GET"]
        };
        for method in methods {
            for status in [200_i64, 400, 404, 500] {
                // Every route answers 200; the failures are rarer and uneven.
                if status != 200 && !rng.chance(35) {
                    continue;
                }
                let mut attributes = vec![
                    KeyValue::new("http.request.method", *method),
                    KeyValue::new("http.route", *route),
                    KeyValue::new("http.response.status_code", status),
                    KeyValue::new("url.scheme", "https"),
                    KeyValue::new(
                        "network.protocol.version",
                        if rng.chance(70) { "2" } else { "1.1" },
                    ),
                ];
                if status >= 500 {
                    attributes.push(KeyValue::new("error.type", status.to_string()));
                }
                let attributes = rng.shuffled(attributes);
                observe(rng, &duration, &attributes, 0.04, (5, 60));
                observe(rng, &request_size, &attributes, 900.0, (5, 20));
                observe(rng, &response_size, &attributes, 4000.0, (5, 20));
            }
        }
    }
    for method in ["GET", "POST", "PUT", "DELETE"] {
        let attributes = rng.shuffled(vec![
            KeyValue::new("http.request.method", method),
            KeyValue::new("url.scheme", "https"),
        ]);
        active.add(rng.below(40) as i64, &attributes);
    }
}

fn record_http_client(meter: &Meter, rng: &mut Lcg) {
    let duration = meter
        .f64_histogram("http.client.request.duration")
        .with_unit("s")
        .with_description("Duration of HTTP client requests.")
        .with_boundaries(vec![
            0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
        ])
        .build();
    let hosts = [
        ("payments.internal", 443_i64),
        ("inventory.internal", 443),
        ("shipping.internal", 443),
        ("search.internal", 9200),
        ("recommendations.internal", 8443),
        ("tax.internal", 443),
        ("fraud.internal", 443),
        ("mail.internal", 8025),
        ("api.stripe.com", 443),
        ("api.sendgrid.com", 443),
    ];
    for (host, port) in hosts {
        for method in ["GET", "POST"] {
            for status in [200_i64, 503] {
                if status == 503 && !rng.chance(40) {
                    continue;
                }
                let mut attributes = vec![
                    KeyValue::new("http.request.method", method),
                    KeyValue::new("server.address", host),
                    KeyValue::new("server.port", port),
                    KeyValue::new("http.response.status_code", status),
                ];
                if status >= 500 {
                    attributes.push(KeyValue::new("error.type", status.to_string()));
                }
                let attributes = rng.shuffled(attributes);
                observe(rng, &duration, &attributes, 0.08, (5, 40));
            }
        }
    }
}

fn record_database(meter: &Meter, rng: &mut Lcg) {
    let duration = meter
        .f64_histogram("db.client.operation.duration")
        .with_unit("s")
        .with_description("Duration of database client operations.")
        .with_boundaries(vec![0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0])
        .build();
    let wait = meter
        .f64_histogram("db.client.connection.wait_time")
        .with_unit("s")
        .with_description("Time spent waiting for a connection from the pool.")
        .with_boundaries(vec![0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0])
        .build();
    let connections = meter
        .i64_up_down_counter("db.client.connection.count")
        .with_unit("{connection}")
        .with_description("Number of connections in the pool.")
        .build();

    let tables = [
        "products",
        "customers",
        "orders",
        "order_items",
        "payments",
        "carts",
        "cart_items",
        "addresses",
        "coupons",
        "inventory",
        "reviews",
        "sessions",
    ];
    for table in tables {
        for operation in ["SELECT", "INSERT", "UPDATE", "DELETE"] {
            if operation != "SELECT" && !rng.chance(50) {
                continue;
            }
            let mut attributes = vec![
                KeyValue::new("db.system.name", "postgresql"),
                KeyValue::new("db.operation.name", operation),
                KeyValue::new("db.collection.name", table),
                KeyValue::new("db.namespace", "shop"),
                KeyValue::new("server.address", "pg-primary.internal"),
            ];
            if rng.chance(5) {
                attributes.push(KeyValue::new("error.type", "40001"));
            }
            let attributes = rng.shuffled(attributes);
            observe(rng, &duration, &attributes, 0.006, (5, 80));
        }
    }
    for pool in ["primary", "replica"] {
        let attributes = rng.shuffled(vec![KeyValue::new("db.client.connection.pool.name", pool)]);
        observe(rng, &wait, &attributes, 0.003, (20, 100));
        for state in ["idle", "used"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("db.client.connection.pool.name", pool),
                KeyValue::new("db.client.connection.state", state),
            ]);
            connections.add(rng.below(20) as i64, &attributes);
        }
    }
}

fn record_host(meter: &Meter, rng: &mut Lcg) {
    let cpu_time = meter
        .f64_counter("process.cpu.time")
        .with_unit("s")
        .with_description("Total CPU seconds broken down by different states.")
        .build();
    let memory = meter
        .i64_up_down_counter("process.memory.usage")
        .with_unit("By")
        .with_description("The amount of physical memory in use.")
        .build();
    let descriptors = meter
        .i64_up_down_counter("process.open_file_descriptor.count")
        .with_unit("{file_descriptor}")
        .with_description("Number of file descriptors in use by the process.")
        .build();
    let utilization = meter
        .f64_gauge("system.cpu.utilization")
        .with_unit("1")
        .with_description("Difference in system.cpu.time since the last measurement, divided by the elapsed time.")
        .build();
    let network = meter
        .u64_counter("system.network.io")
        .with_unit("By")
        .with_description("The number of bytes transmitted and received.")
        .build();
    let filesystem = meter
        .i64_up_down_counter("system.filesystem.usage")
        .with_unit("By")
        .with_description("Filesystem bytes used.")
        .build();

    for state in ["user", "system"] {
        cpu_time.add(
            rng.spread(5000.0),
            &[KeyValue::new("process.cpu.state", state)],
        );
    }
    memory.add(rng.spread(400_000_000.0) as i64, &[]);
    descriptors.add(rng.below(900) as i64, &[]);
    for cpu in 0..16_i64 {
        for state in ["user", "system", "idle", "iowait"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("system.cpu.logical_number", cpu),
                KeyValue::new("system.cpu.state", state),
            ]);
            utilization.record(rng.unit(), &attributes);
        }
    }
    for device in ["eth0", "lo"] {
        for direction in ["transmit", "receive"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("network.interface.name", device),
                KeyValue::new("network.io.direction", direction),
            ]);
            network.add(rng.spread(2.0e9) as u64, &attributes);
        }
    }
    for (device, mountpoint, kind) in [
        ("/dev/nvme0n1p1", "/", "ext4"),
        ("/dev/nvme1n1", "/var/lib/data", "xfs"),
        ("tmpfs", "/tmp", "tmpfs"),
    ] {
        for state in ["used", "free", "reserved"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("system.device", device),
                KeyValue::new("system.filesystem.mountpoint", mountpoint),
                KeyValue::new("system.filesystem.type", kind),
                KeyValue::new("system.filesystem.state", state),
            ]);
            filesystem.add(rng.spread(5.0e10) as i64, &attributes);
        }
    }
}

fn record_business(meter: &Meter, rng: &mut Lcg) {
    let orders = meter
        .u64_counter("shop.orders.processed")
        .with_unit("{order}")
        .with_description("Orders that completed checkout.")
        .build();
    let order_value = meter
        .f64_histogram("shop.order.value")
        .with_unit("{USD}")
        .with_description("Value of completed orders.")
        .with_boundaries(vec![5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0])
        .build();
    let queue_depth = meter
        .i64_gauge("shop.queue.depth")
        .with_unit("{message}")
        .with_description("Messages waiting in a queue.")
        .build();
    let cache = meter
        .u64_counter("shop.cache.requests")
        .with_unit("{request}")
        .with_description("Cache lookups by outcome.")
        .build();
    let job_duration = meter
        .f64_histogram("shop.job.duration")
        .with_unit("ms")
        .with_description("Duration of background jobs.")
        .with_boundaries(vec![
            10.0, 50.0, 100.0, 500.0, 1000.0, 5000.0, 30_000.0, 60_000.0,
        ])
        .build();
    let throughput = meter
        .f64_gauge("shop.export.throughput")
        .with_unit("By/s")
        .with_description("Bytes per second written by the export job.")
        .build();
    let logins = meter
        .u64_counter("shop.login.attempts_total")
        .with_description("Login attempts by client and outcome.")
        .build();
    let flags = meter
        .f64_gauge("shop.feature.enabled")
        .with_unit("1")
        .with_description("Whether a feature flag is on for this instance.")
        .build();

    let regions = ["eu", "us", "apac"];
    let payment_methods = ["card", "paypal", "sepa", "klarna", "voucher"];
    for tier in ["free", "plus", "pro", "enterprise"] {
        for method in payment_methods {
            for region in regions {
                let attributes = rng.shuffled(vec![
                    KeyValue::new("customer.tier", tier),
                    KeyValue::new("payment.method", method),
                    KeyValue::new("region", region),
                ]);
                orders.add(1 + rng.below(50_000) as u64, &attributes);
            }
        }
    }
    for method in payment_methods {
        for region in regions {
            let attributes = rng.shuffled(vec![
                KeyValue::new("payment.method", method),
                KeyValue::new("region", region),
            ]);
            observe(rng, &order_value, &attributes, 60.0, (20, 100));
        }
    }
    for queue in [
        "orders.created",
        "orders.paid",
        "orders.shipped",
        "mail.outbound",
        "mail.retry",
        "search.index",
        "inventory.sync",
        "payments.reconcile",
        "audit.log",
        "dead.letter",
    ] {
        queue_depth.record(
            rng.below(2000) as i64,
            &[KeyValue::new("messaging.destination.name", queue)],
        );
    }
    for name in ["products", "customers", "prices", "sessions"] {
        for result in ["hit", "miss"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("cache.name", name),
                KeyValue::new("cache.result", result),
            ]);
            cache.add(1 + rng.below(1_000_000) as u64, &attributes);
        }
    }
    for job in [
        "reindex",
        "export.orders",
        "export.customers",
        "mail.digest",
        "cleanup.sessions",
        "cleanup.carts",
        "sync.inventory",
        "sync.prices",
        "reconcile.payments",
        "report.daily",
        "report.weekly",
        "thumbnails",
        "fraud.scan",
        "backup",
    ] {
        for outcome in ["ok", "failed"] {
            if outcome == "failed" && !rng.chance(30) {
                continue;
            }
            let attributes = rng.shuffled(vec![
                KeyValue::new("job.name", job),
                KeyValue::new("job.outcome", outcome),
            ]);
            observe(rng, &job_duration, &attributes, 800.0, (3, 20));
        }
    }
    for destination in ["s3", "gcs", "sftp"] {
        throughput.record(
            rng.spread(5.0e6),
            &[KeyValue::new("destination", destination)],
        );
    }
    for agent in USER_AGENTS {
        for outcome in ["success", "failure"] {
            let attributes = rng.shuffled(vec![
                KeyValue::new("user_agent.original", agent),
                KeyValue::new("outcome", outcome),
            ]);
            logins.add(1 + rng.below(100_000) as u64, &attributes);
        }
    }
    for flag in [
        "new-checkout",
        "express-shipping",
        "gift-cards",
        "bnpl",
        "recommendations-v2",
        "search-typeahead",
        "address-autocomplete",
        "loyalty-points",
        "dark-mode",
        "one-click-reorder",
        "split-payments",
        "tax-engine-v3",
    ] {
        flags.record(
            f64::from(u8::from(rng.chance(50))),
            &[KeyValue::new("feature.flag", flag)],
        );
    }
}
