/* aidecore: the phone core's C interface (rust/crates/aide-mobile,
 * src/ffi.rs). ios/Aidecore.m wraps it in the Objective-C names the
 * iPhone app calls (AidecoreStart, AidecoreInfo, ...). */
#ifndef AIDECORE_H
#define AIDECORE_H

#include <stdbool.h>
#include <stdint.h>

/* Start: on success *port and *token (free it with aidecore_free) and
 * true; else *err (free it too) and false. */
bool aidecore_start(const char *data_dir, int64_t *port, char **token, char **err);
void aidecore_resume(void);
int64_t aidecore_port(void);
void aidecore_pause(void);
void aidecore_network_changed(void);
void aidecore_path_changed(void);
void aidecore_free(char *s);

#endif
