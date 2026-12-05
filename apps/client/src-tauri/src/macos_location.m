#import <CoreLocation/CoreLocation.h>
#import <Foundation/Foundation.h>
#include <pthread.h>

@interface DumpLocationDelegate : NSObject <CLLocationManagerDelegate>
@property (nonatomic, strong) CLLocationManager *manager;
@property (nonatomic, assign) double lat;
@property (nonatomic, assign) double lon;
@property (nonatomic, assign) double acc;
@property (nonatomic, assign) double heading;
@property (nonatomic, assign) double speed;
@property (nonatomic, assign) int hasFix;
@property (nonatomic, assign) int failed;
@end

static pthread_mutex_t g_loc_lock = PTHREAD_MUTEX_INITIALIZER;
static DumpLocationDelegate *g_delegate = nil;

@implementation DumpLocationDelegate

- (void)locationManager:(CLLocationManager *)manager didUpdateLocations:(NSArray<CLLocation *> *)locations {
    (void)manager;
    CLLocation *loc = locations.lastObject;
    if (!loc || loc.horizontalAccuracy < 0) return;

    pthread_mutex_lock(&g_loc_lock);
    self.lat = loc.coordinate.latitude;
    self.lon = loc.coordinate.longitude;
    self.acc = loc.horizontalAccuracy;
    self.heading = loc.course >= 0 ? loc.course : -1.0;
    self.speed = loc.speed >= 0 ? loc.speed : -1.0;
    self.hasFix = 1;
    self.failed = 0;
    pthread_mutex_unlock(&g_loc_lock);
}

- (void)locationManager:(CLLocationManager *)manager didFailWithError:(NSError *)error {
    (void)manager;
    if (error.code == kCLErrorLocationUnknown) {
        return; // Temporary; CoreLocation keeps trying
    }
    pthread_mutex_lock(&g_loc_lock);
    self.failed = 1;
    pthread_mutex_unlock(&g_loc_lock);
}

- (void)locationManagerDidChangeAuthorization:(CLLocationManager *)manager {
    CLAuthorizationStatus status = manager.authorizationStatus;
    if (status == kCLAuthorizationStatusDenied || status == kCLAuthorizationStatusRestricted) {
        pthread_mutex_lock(&g_loc_lock);
        self.failed = 1;
        pthread_mutex_unlock(&g_loc_lock);
    } else if (status == kCLAuthorizationStatusAuthorizedAlways ||
               status == kCLAuthorizationStatusAuthorized) {
        [manager startUpdatingLocation];
    }
}

@end

void dump_macos_start_location(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!g_delegate) {
            g_delegate = [[DumpLocationDelegate alloc] init];
            g_delegate.manager = [[CLLocationManager alloc] init];
            g_delegate.manager.delegate = g_delegate;
            g_delegate.manager.desiredAccuracy = kCLLocationAccuracyBest;
            g_delegate.manager.distanceFilter = kCLDistanceFilterNone;
        }
        pthread_mutex_lock(&g_loc_lock);
        g_delegate.failed = 0;
        pthread_mutex_unlock(&g_loc_lock);

        if ([g_delegate.manager respondsToSelector:@selector(requestWhenInUseAuthorization)]) {
            [g_delegate.manager requestWhenInUseAuthorization];
        }
        [g_delegate.manager startUpdatingLocation];

        CLLocation *cached = g_delegate.manager.location;
        if (cached && cached.horizontalAccuracy >= 0) {
            pthread_mutex_lock(&g_loc_lock);
            g_delegate.lat = cached.coordinate.latitude;
            g_delegate.lon = cached.coordinate.longitude;
            g_delegate.acc = cached.horizontalAccuracy;
            g_delegate.heading = cached.course >= 0 ? cached.course : -1.0;
            g_delegate.speed = cached.speed >= 0 ? cached.speed : -1.0;
            g_delegate.hasFix = 1;
            pthread_mutex_unlock(&g_loc_lock);
        }
    });
}

// Returns: 1 = fix ready, 0 = still waiting, -1 = denied/failed
int dump_macos_poll_location(double *lat, double *lon, double *acc, double *heading, double *speed) {
    int result = 0;
    pthread_mutex_lock(&g_loc_lock);
    if (g_delegate) {
        if (g_delegate.hasFix) {
            *lat = g_delegate.lat;
            *lon = g_delegate.lon;
            *acc = g_delegate.acc;
            *heading = g_delegate.heading;
            *speed = g_delegate.speed;
            result = 1;
        } else if (g_delegate.failed) {
            result = -1;
        }
    }
    pthread_mutex_unlock(&g_loc_lock);
    return result;
}
