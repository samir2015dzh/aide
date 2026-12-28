// The phone core (rust/crates/aide-mobile) as the iPhone app calls it: the
// names gomobile gave cmd/aide-mobile/android, so the app builds the same
// against this core's framework or the Go one's.
#ifndef __Aidecore_H__
#define __Aidecore_H__

@import Foundation;

/// Where the core serves LocalService: 127.0.0.1:port, to callers that send
/// "Authorization: Bearer <token>".
@interface AidecoreInfo : NSObject
- (nonnull instancetype)init;
- (nonnull instancetype)initWithPort:(long)port token:(NSString* _Nonnull)token;
@property (nonatomic) long port;
@property (nonatomic) NSString* _Nonnull token;
@end

/// Connects again over the network now in use.
FOUNDATION_EXPORT void AidecoreNetworkChanged(void);

/// Connects again when the device's addresses are not those last seen.
FOUNDATION_EXPORT void AidecorePathChanged(void);

/// Stops following the machines, keeping the relay connection to try again
/// first (the app went to the background).
FOUNDATION_EXPORT void AidecorePause(void);

/// The loopback port serving LocalService now (it may change across pause
/// and resume), or 0 before start.
FOUNDATION_EXPORT long AidecorePort(void);

/// Keeps the relay connection up (the app came to the front).
FOUNDATION_EXPORT void AidecoreResume(void);

/// Starts the owner role with its data in dataDir (once per process; later
/// calls return the same port and token).
FOUNDATION_EXPORT AidecoreInfo* _Nullable AidecoreStart(NSString* _Nullable dataDir, NSError* _Nullable* _Nullable error);

#endif
