// Aidecore.h's names over the core's C interface (include/aidecore.h).
#import "Aidecore.h"
#include "../include/aidecore.h" // by its path: on a Mac's disk "aidecore.h" is Aidecore.h too

@implementation AidecoreInfo

- (nonnull instancetype)init {
    return [self initWithPort:0 token:@""];
}

- (nonnull instancetype)initWithPort:(long)port token:(NSString* _Nonnull)token {
    if ((self = [super init])) {
        _port = port;
        _token = [token copy];
    }
    return self;
}

@end

AidecoreInfo* _Nullable AidecoreStart(NSString* _Nullable dataDir, NSError* _Nullable* _Nullable error) {
    int64_t port = 0;
    char *token = NULL;
    char *err = NULL;
    if (!aidecore_start(dataDir ? dataDir.UTF8String : "", &port, &token, &err)) {
        if (error) {
            NSString *msg = err ? [NSString stringWithUTF8String:err] : nil;
            *error = [NSError errorWithDomain:@"go" code:1 userInfo:@{NSLocalizedDescriptionKey: msg ?: @"the core did not start"}];
        }
        aidecore_free(err);
        return nil;
    }
    NSString *t = token ? [NSString stringWithUTF8String:token] : nil;
    aidecore_free(token);
    return [[AidecoreInfo alloc] initWithPort:(long)port token:t ?: @""];
}

void AidecoreResume(void) {
    aidecore_resume();
}

long AidecorePort(void) {
    return (long)aidecore_port();
}

void AidecorePause(void) {
    aidecore_pause();
}

void AidecoreNetworkChanged(void) {
    aidecore_network_changed();
}

void AidecorePathChanged(void) {
    aidecore_path_changed();
}
