/*
 * Evidence helpers for the standalone X07 host fixture.
 *
 * Every record carries the local key K the validator needs: the deployment
 * identity, the authenticated X11 endpoint, the single ABI v2 instance and the
 * two real application connections on that instance.  Missing evidence, a
 * wire-probe-only run or two connections on different instances cannot pass.
 */
#ifndef X07_HOST_EVIDENCE_H
#define X07_HOST_EVIDENCE_H

#include "x07-host.h"

void x07_evidence_set_app_operation(x07_evidence *evidence);
void x07_evidence_set_app_text(x07_evidence *evidence, app_connection *connection,
                               const char *text);
int x07_evidence_same_instance(const x07_evidence *evidence);

#endif /* X07_HOST_EVIDENCE_H */
