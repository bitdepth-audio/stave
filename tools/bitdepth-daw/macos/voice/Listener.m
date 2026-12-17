// Bitdepth Voice: a menu-bar companion that hears requests for Bloom on the
// Mac's own microphone (Apple Speech, on device) and hands each one to
// actions.py: a few phrases run at once; anything else goes to Bloom's chat.
//
// Two ways to listen (the menu switches, and remembers):
//   Push to talk (default): hold Right Option, speak, let go. Nothing is
//     heard otherwise, so music and singing while recording never fire.
//   Hands-free: always listening, an utterance ends after a pause; the chat
//     only gets phrases that start with "Bloom" or "Bitdepth".
//
// Bloom may speak its chat replies. Pressing the key hushes it (POST
// /api/chat/hush), and hands-free stops listening while Bloom speaks and for
// a moment after (GET /api/chat/speech), so it never hears itself.
#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#import <CoreMedia/CoreMedia.h>
#import <QuartzCore/QuartzCore.h>
#import "Hotkey.h"

static NSArray *phrases(void) { return @[@"pull up the tuner", @"show tuner", @"switch to Halo", @"switch to Anvil", @"select Vocal", @"Anvil down three dB", @"set Anvil to minus fifteen", @"vocals down two", @"quick mixdown"]; }
static NSString *logPath(void) { return [NSTemporaryDirectory() stringByAppendingPathComponent:@"bitdepth-voice-status.json"]; }
static NSString *const ModeKey = @"handsFree";
/// A tap shorter than this is a slip of the finger, not a request.
static const CFTimeInterval MinHold = 0.3;
/// Hands-free stays deaf this long after Bloom stops speaking (the room's echo).
static const double AfterSpeechMs = 300;
/// How often hands-free asks Bloom whether it is speaking.
static const int64_t SpeechPollMs = 100;
static NSString *api(NSString *path) {
    NSString *base = NSProcessInfo.processInfo.environment[@"BITDEPTH_API"] ?: @"http://127.0.0.1:7350";
    return [base stringByAppendingString:path];
}
typedef NS_ENUM(NSInteger, Shown) { ShownIdle, ShownListening, ShownWorking };

@interface Listener : NSObject <NSApplicationDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>
@end
@implementation Listener {
    NSStatusItem *item;
    NSMenuItem *statusItem, *lastAction, *pushItem, *freeItem, *talkItem;
    Hotkey *hotkey;
    SFSpeechRecognizer *speech;
    SFSpeechAudioBufferRecognitionRequest *request;
    SFSpeechRecognitionTask *task;
    AVCaptureSession *capture;
    dispatch_queue_t samples, actions;
    NSURLSession *bloom;
    dispatch_source_t speechPoll;
    BOOL polling; // main queue: a speech status request is out
    NSInteger generation;
    // handsFree is the mode; the rest belong to the samples queue.
    BOOL handsFree, ready, receivedAudio, ending, pushRequest;
    BOOL bloomSpeaking, resumeAfterSpeech; // samples queue
    BOOL talking; // main queue: push to talk is held (or Talk now is on)
    CFTimeInterval lastVoice, partialTime, began, pressed;
    NSString *transcript, *mic, *status, *last, *testFile;
}

#pragma mark Menu bar

- (void)report:(NSString *)message {
    dispatch_async(dispatch_get_main_queue(), ^{
        self->status = message;
        self->statusItem.title = message;
        self->item.button.toolTip = message;
        NSDictionary *d=@{@"status":message,@"last":self->last?:@"",@"handsFree":@(self->handsFree),@"pid":@(NSProcessInfo.processInfo.processIdentifier),@"time":@([NSDate date].timeIntervalSince1970)};
        [[NSJSONSerialization dataWithJSONObject:d options:0 error:nil] writeToFile:logPath() atomically:YES];
    });
}
/// The menu-bar title: ○ waiting for the hotkey, ◉ hands-free listening,
/// ● hearing you, ◐ working on what was heard.
- (void)show:(Shown)s {
    dispatch_async(dispatch_get_main_queue(), ^{
        // A request finishing while the key is down again: still listening.
        Shown s2 = s==ShownIdle && self->talking ? ShownListening : s;
        NSString *t = s2==ShownListening ? @"● Listening" : s2==ShownWorking ? @"◐ Voice" : self->handsFree ? @"◉ Voice" : @"○ Voice";
        self->item.button.title = t;
        self->talkItem.title = s2==ShownListening && !self->handsFree ? @"Stop and Send" : @"Talk Now";
        self->talkItem.enabled = !self->handsFree;
    });
}
- (void)setMode:(BOOL)free {
    handsFree = free;
    [NSUserDefaults.standardUserDefaults setBool:free forKey:ModeKey];
    pushItem.state = free ? NSControlStateValueOff : NSControlStateValueOn;
    freeItem.state = free ? NSControlStateValueOn : NSControlStateValueOff;
    talking = NO;
    dispatch_async(samples, ^{
        [self cancelRequest];
        if (!self->ready) return;
        if (free) [self listen];
        [self show:ShownIdle];
        [self report:free ? [@"Listening on " stringByAppendingString:self->mic] : [NSString stringWithFormat:@"Hold Right Option to talk (%@)", self->mic]];
    });
}
- (void)choosePush:(id)sender { [self setMode:NO]; }
- (void)chooseFree:(id)sender { [self setMode:YES]; }
- (void)talkNow:(id)sender { [self talk:!talking]; }

#pragma mark Bloom's speech

/// Pressing the key cuts Bloom off: you are about to speak.
- (void)hushBloom {
    NSMutableURLRequest *r = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:api(@"/api/chat/hush")]];
    r.HTTPMethod = @"POST"; r.timeoutInterval = 1;
    [[bloom dataTaskWithRequest:r] resume];
}
/// Hands-free: whether Bloom is speaking (or just stopped), so as not to hear it.
- (void)pollSpeech {
    if (!handsFree || polling) return;
    polling = YES;
    NSMutableURLRequest *r = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:api(@"/api/chat/speech")]];
    r.timeoutInterval = 0.5;
    [[bloom dataTaskWithRequest:r completionHandler:^(NSData *data, NSURLResponse *res, NSError *e) {
        NSDictionary *d = data && !e ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        id quiet = [d isKindOfClass:NSDictionary.class] ? d[@"quiet_ms"] : nil;
        BOOL speaking = [d isKindOfClass:NSDictionary.class] && ([d[@"speaking"] boolValue] || ([quiet isKindOfClass:NSNumber.class] && [quiet doubleValue] < AfterSpeechMs));
        dispatch_async(self->samples, ^{ self->bloomSpeaking = speaking; });
        dispatch_async(dispatch_get_main_queue(), ^{ self->polling = NO; });
    }] resume];
}

#pragma mark Push to talk

- (void)talk:(BOOL)down {
    if (handsFree || down == talking) return;
    talking = down;
    if (down) [self hushBloom];
    CFTimeInterval now = CACurrentMediaTime();
    if (down) pressed = now;
    CFTimeInterval held = now - pressed;
    if (down) [self show:ShownListening];
    dispatch_async(samples, ^{
        if (!self->ready) { [self show:ShownIdle]; return; }
        if (down) { [self cancelRequest]; [self startRequest:YES]; return; }
        if (!self->request || !self->pushRequest || self->ending) return;
        if (held < MinHold) { [self cancelRequest]; [self show:ShownIdle]; return; }
        self->ending = YES; [self->request endAudio];
        [self show:ShownWorking];
    });
}

#pragma mark Recognition (samples queue)

- (void)cancelRequest {
    generation++;
    [task cancel]; task = nil; request = nil; ending = NO;
}
- (void)runPhrase:(NSString *)phrase ended:(CFTimeInterval)ended push:(BOOL)push {
    dispatch_async(actions,^{
        NSTask *child=[NSTask new]; child.executableURL=[NSURL fileURLWithPath:@"/usr/bin/python3"];
        child.arguments=@[[NSBundle.mainBundle pathForResource:@"actions" ofType:@"py"],push?@"--push-to-talk":@"--hands-free",phrase];
        NSPipe *p=[NSPipe pipe]; child.standardOutput=p; child.standardError=p;
        NSError *err=nil;
        if (![child launchAndReturnError:&err]) { [self report:err.localizedDescription]; [self show:ShownIdle]; return; }
        NSData *data=[p.fileHandleForReading readDataToEndOfFile]; [child waitUntilExit];
        NSString *message=[[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (push && !message.length) message=[@"Nothing to do for: " stringByAppendingString:phrase];
        if (message.length) dispatch_async(dispatch_get_main_queue(),^{
            self->last = [NSString stringWithFormat:@"%@  ·  %.0f ms since speech ended",message,1000*(CACurrentMediaTime()-ended)];
            self->lastAction.title=self->last; [self report:self->status?:@"Ready"];
        });
        [self show:ShownIdle];
    });
}
/// Hands-free: one utterance, then the next.
- (void)listen { [self startRequest:NO]; }
- (void)startRequest:(BOOL)push {
    generation++; NSInteger gen=generation; ending=NO; began=CACurrentMediaTime(); lastVoice=began; partialTime=0; transcript=nil; pushRequest=push;
    request=[SFSpeechAudioBufferRecognitionRequest new]; request.requiresOnDeviceRecognition=YES;
    request.shouldReportPartialResults=YES; request.contextualStrings=phrases();
    // A held key may carry a whole request; hands-free listens for short commands.
    request.taskHint=push?SFSpeechRecognitionTaskHintDictation:SFSpeechRecognitionTaskHintConfirmation;
    __weak Listener *owner=self;
    task=[speech recognitionTaskWithRequest:request resultHandler:^(SFSpeechRecognitionResult *r,NSError *e){
        Listener *self=owner; if (!self) return;
        dispatch_async(self->samples,^{
            if(gen!=self->generation)return;
            if(r) { self->transcript=r.bestTranscription.formattedString; self->partialTime=CACurrentMediaTime(); }
            if(!(r.isFinal || e)) return;
            // Push to talk: what was heard before an error still counts.
            NSString *phrase=(r.isFinal || push) ? self->transcript : nil; CFTimeInterval ended=self->lastVoice;
            self->generation++; self->request=nil; self->task=nil;
            BOOL noSpeech=e && (e.code==1110 || e.code==203 || e.code==216 || e.code==301);
            if(phrase.length) [self runPhrase:phrase ended:ended push:push];
            else if(push) { [self report:@"Didn't catch that: hold Right Option while you speak"]; [self show:ShownIdle]; }
            if(e && !noSpeech)[self report:[NSString stringWithFormat:@"Speech engine: %@",e.localizedDescription]];
            if(push || !self->handsFree) return;
            NSInteger token=self->generation;
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(e && !noSpeech?2.0:0.01)*NSEC_PER_SEC),self->samples,^{if(self->generation==token && self->handsFree)[self listen];});
        });
    }];
}
- (void)captureOutput:(AVCaptureOutput *)out didOutputSampleBuffer:(CMSampleBufferRef)buffer fromConnection:(AVCaptureConnection *)connection {
    CFTimeInterval now=CACurrentMediaTime();
    if (!receivedAudio) {
        receivedAudio=YES; ready=YES;
        [self report:handsFree ? [@"Listening on " stringByAppendingString:mic] : [NSString stringWithFormat:@"Hold Right Option to talk (%@)", mic]];
        if (handsFree) [self listen];
        [self show:ShownIdle];
    }
    // Hands-free never hears Bloom's own voice: what was heard meanwhile is
    // dropped, and listening starts afresh once it is quiet.
    if (handsFree && bloomSpeaking) {
        if (request) { [self cancelRequest]; resumeAfterSpeech=YES; }
        return;
    }
    if (resumeAfterSpeech) { resumeAfterSpeech=NO; if (handsFree && !request) [self listen]; }
    if (!request || ending) return;
    [request appendAudioSampleBuffer:buffer];
    CMBlockBufferRef block=CMSampleBufferGetDataBuffer(buffer);
    size_t length=0,total=0; char *bytes=NULL;
    if (block && CMBlockBufferGetDataPointer(block,0,&length,&total,&bytes)==kCMBlockBufferNoErr) {
        float energy=0; const int16_t *v=(const int16_t*)bytes; size_t n=length/2;
        for(size_t i=0;i<n;i+=4){float x=v[i]/32768.f;energy+=x*x;}
        if(n && energy*4/n>0.00006f) lastVoice=now;
    }
    // Hands-free ends an utterance at a pause; push to talk when the key is let go.
    BOOL paused=!pushRequest && transcript.length && now-lastVoice>0.6 && now-partialTime>0.26;
    if (paused || now-began>53) {
        ending=YES; [request endAudio];
        // At the time limit, push to talk sends what it has; the key's release then does nothing.
        if (pushRequest) dispatch_async(dispatch_get_main_queue(), ^{ self->talking=NO; [self show:ShownWorking]; });
    }
}

#pragma mark Setup

- (void)startCapture {
    dispatch_async(samples,^{
        AVCaptureDevice *input=nil;
        for(AVCaptureDevice *d in [AVCaptureDevice devicesWithMediaType:AVMediaTypeAudio]) {
            NSString *n=d.localizedName.lowercaseString;
            if([n containsString:@"macbook"] || [n containsString:@"built-in"] || [n containsString:@"imac"] || [n containsString:@"mac mini"]){input=d;break;}
        }
        if(!input) {input=[AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];}
        if(!input){[self report:@"No voice microphone available"];return;}
        self->mic=input.localizedName;
        if([self->mic.lowercaseString containsString:@"apollo"]){[self report:@"Choose a voice microphone in macOS Sound Input; Apollo is reserved for Bitdepth"];return;}
        NSError *err=nil;
        AVCaptureDeviceInput *di=[AVCaptureDeviceInput deviceInputWithDevice:input error:&err];
        self->capture=[AVCaptureSession new];
        if(!di || ![self->capture canAddInput:di]){[self report:err.localizedDescription?:@"Microphone unavailable"];return;}
        [self->capture addInput:di];
        AVCaptureAudioDataOutput *o=[AVCaptureAudioDataOutput new];
        o.audioSettings=@{AVFormatIDKey:@(kAudioFormatLinearPCM),AVLinearPCMBitDepthKey:@16,AVLinearPCMIsFloatKey:@NO,AVLinearPCMIsBigEndianKey:@NO,AVNumberOfChannelsKey:@1,AVSampleRateKey:@16000};
        [o setSampleBufferDelegate:self queue:self->samples];
        if(![self->capture canAddOutput:o]){[self report:@"Microphone capture unavailable"];return;}
        [self->capture addOutput:o]; [self->capture startRunning];
    });
}
- (void)authorized {
    speech=[[SFSpeechRecognizer alloc] initWithLocale:[[NSLocale alloc]initWithLocaleIdentifier:@"en-US"]];
    if(!speech || !speech.supportsOnDeviceRecognition){[self report:@"English on-device speech recognition is unavailable"];return;}
    if(testFile){
        SFSpeechURLRecognitionRequest *r=[[SFSpeechURLRecognitionRequest alloc]initWithURL:[NSURL fileURLWithPath:testFile]];
        r.requiresOnDeviceRecognition=YES; r.contextualStrings=phrases(); r.shouldReportPartialResults=NO;
        task=[speech recognitionTaskWithRequest:r resultHandler:^(SFSpeechRecognitionResult *result,NSError *e){
            if(e || result.isFinal){fprintf(stdout,"%s\n",[(e?e.localizedDescription:result.bestTranscription.formattedString) UTF8String]);fflush(stdout);[NSApp terminate:nil];}
        }];return;
    }
    [self report:@"Waiting for microphone permission"];
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL ok){
        if(ok)[self startCapture]; else [self report:@"Microphone permission is required in System Settings"];
    }];
}
- (NSMenuItem *)add:(NSMenu *)menu title:(NSString *)title action:(SEL)action {
    NSMenuItem *m=[menu addItemWithTitle:title action:action keyEquivalent:@""]; m.target=self; return m;
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    samples=dispatch_queue_create("audio.bitdepth.voice.samples",DISPATCH_QUEUE_SERIAL);
    actions=dispatch_queue_create("audio.bitdepth.voice.actions",DISPATCH_QUEUE_SERIAL);
    NSURLSessionConfiguration *local=NSURLSessionConfiguration.ephemeralSessionConfiguration;
    local.connectionProxyDictionary=@{}; // Bloom is on this Mac: never through a proxy
    bloom=[NSURLSession sessionWithConfiguration:local];
    speechPoll=dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER,0,0,dispatch_get_main_queue());
    dispatch_source_set_timer(speechPoll,DISPATCH_TIME_NOW,SpeechPollMs*NSEC_PER_MSEC,20*NSEC_PER_MSEC);
    __weak Listener *poller=self;
    dispatch_source_set_event_handler(speechPoll,^{ [poller pollSpeech]; });
    dispatch_resume(speechPoll);
    item=[NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength]; item.button.title=@"○ Voice";
    NSMenu *menu=[NSMenu new]; menu.autoenablesItems=NO;
    statusItem=[menu addItemWithTitle:@"Starting" action:nil keyEquivalent:@""];
    lastAction=[menu addItemWithTitle:@"Ready for a request" action:nil keyEquivalent:@""];
    [menu addItem:[NSMenuItem separatorItem]];
    pushItem=[self add:menu title:@"Push to Talk: Hold Right Option" action:@selector(choosePush:)];
    freeItem=[self add:menu title:@"Hands-Free: Start with “Bloom…”" action:@selector(chooseFree:)];
    talkItem=[self add:menu title:@"Talk Now" action:@selector(talkNow:)];
    [menu addItem:[NSMenuItem separatorItem]];
    [menu addItemWithTitle:@"Instant commands (anything else goes to Bloom's chat):" action:nil keyEquivalent:@""].enabled=NO;
    for(NSString *phrase in phrases())[menu addItemWithTitle:phrase action:nil keyEquivalent:@""].enabled=NO;
    [menu addItem:[NSMenuItem separatorItem]];
    [menu addItemWithTitle:@"Quit Bitdepth Voice" action:@selector(terminate:) keyEquivalent:@"q"];item.menu=menu;
    handsFree=[NSUserDefaults.standardUserDefaults boolForKey:ModeKey];
    pushItem.state=handsFree?NSControlStateValueOff:NSControlStateValueOn; freeItem.state=handsFree?NSControlStateValueOn:NSControlStateValueOff;
    [self show:ShownIdle];
    __weak Listener *owner=self;
    hotkey=[[Hotkey alloc] initWithHandler:^(BOOL down){ [owner talk:down]; }];
    NSArray *args=NSProcessInfo.processInfo.arguments;
    if(args.count==3 && [args[1] isEqual:@"--transcribe"])testFile=args[2];
    [self report:@"Waiting for speech recognition permission"];
    [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus s){
        dispatch_async(dispatch_get_main_queue(),^{
            if(s==SFSpeechRecognizerAuthorizationStatusAuthorized)[self authorized];
            else [self report:[NSString stringWithFormat:@"Speech recognition permission required (%ld)",(long)s]];
        });
    }];
}
@end
int main(int argc,const char **argv){ @autoreleasepool{
    NSApplication *app=NSApplication.sharedApplication; [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
    Listener *delegate=[Listener new]; app.delegate=delegate; [app run]; (void)delegate; return 0;
}}
