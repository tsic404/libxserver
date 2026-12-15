//! Legacy ABI major 1 tickets across the v1/v2 boundary.

use acceptance::v1_leases as legacy;

#[test]
fn v2_entries_reject_a_v1_ticket_and_the_v1_return_still_settles() {
    legacy::legacy_v1_ticket__v2_entries_reject_and_the_v1_return_still_settles()
        .expect("legacy cross-ABI ticket");
}
