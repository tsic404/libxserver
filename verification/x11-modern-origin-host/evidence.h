/*
 * Evidence helpers for the standalone X11 connection-origin host fixture.
 *
 * Every record carries the local key K the validator needs: the deployment
 * identity, the authenticated X11 endpoint, the single ABI v2 instance, the
 * two real application peers with connection refs, their origin-bearing
 * dequeues and the real presentation receipts.
 */
#ifndef ORIGIN_HOST_EVIDENCE_H
#define ORIGIN_HOST_EVIDENCE_H

#include "origin-host.h"

void origin_evidence_set_app_operation(origin_evidence *evidence);
int origin_evidence_correlate_input(origin_evidence *evidence);

#endif /* ORIGIN_HOST_EVIDENCE_H */
