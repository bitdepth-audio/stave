#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#import <CoreMedia/CoreMedia.h>
#import <QuartzCore/QuartzCore.h>

static NSArray *phrases(void) { return @[@"pull up the tuner", @"show tuner", @"switch to Halo", @"switch to Anvil", @"select Vocal", @"Anvil down three dB", @"set Anvil to minus fifteen", @"vocals down two", @"quick mixdown"]; }
static NSString *logPath(void) { return [NSTemporaryDirectory() stringByAppendingPathComponent:@"bitdepth-voice-status.json"]; }
@interface Listener : NSObject <NSApplicationDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>
@end
@implementation Listener {
    NSStatusItem *item;
    NSMenuItem *statusItem, *lastAction;
    SFSpeechRecognizer *speech;
    SFSpeechAudioBufferRecognitionRequest *request;
    SFSpeechRecognitionTask *task;
    AVCaptureSession *capture;
    dispatch_queue_t samples, actions;
    NSInteger generation;
    BOOL receivedAudio, ending;
    CFTimeInterval lastVoice, partialTime, began;
    NSString *transcript, *mic, *status, *last, *testFile;
}
- (void)report:(NSString *)message {
    dispatch_async(dispatch_get_main_queue(), ^{
        self->status = message;
        self->statusItem.title = message;
        self->item.button.title = [message hasPrefix:@"Listening"] ? @"◉ Voice" : @"○ Voice";
        self->item.button.toolTip = message;
        NSDictionary *d=@{@"status":message,@"last":self->last?:@"",@"pid":@(NSProcessInfo.processInfo.processIdentifier),@"time":@([NSDate date].timeIntervalSince1970)};
        [[NSJSONSerialization dataWithJSONObject:d options:0 error:nil] writeToFile:logPath() atomically:YES];
    });
}
- (void)runPhrase:(NSString *)phrase ended:(CFTimeInterval)ended {
    dispatch_async(actions,^{
        NSTask *child=[NSTask new]; child.executableURL=[NSURL fileURLWithPath:@"/usr/bin/python3"];
        child.arguments=@[[NSBundle.mainBundle pathForResource:@"actions" ofType:@"py"],phrase];
        NSPipe *p=[NSPipe pipe]; child.standardOutput=p; child.standardError=p;
        NSError *err=nil;
        if (![child launchAndReturnError:&err]) { [self report:err.localizedDescription]; return; }
        NSData *data=[p.fileHandleForReading readDataToEndOfFile]; [child waitUntilExit];
        NSString *message=[[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (message.length) dispatch_async(dispatch_get_main_queue(),^{
            self->last = [NSString stringWithFormat:@"%@  ·  %.0f ms since speech ended",message,1000*(CACurrentMediaTime()-ended)];
            self->lastAction.title=self->last; [self report:self->status?:@"Listening"];
        });
    });
}
- (void)listen {
    generation++; NSInteger gen=generation; ending=NO; began=CACurrentMediaTime(); lastVoice=began; partialTime=0; transcript=nil;
    request=[SFSpeechAudioBufferRecognitionRequest new]; request.requiresOnDeviceRecognition=YES;
    request.shouldReportPartialResults=YES; request.taskHint=SFSpeechRecognitionTaskHintConfirmation; request.contextualStrings=phrases();
    __weak Listener *owner=self;
    task=[speech recognitionTaskWithRequest:request resultHandler:^(SFSpeechRecognitionResult *r,NSError *e){
        Listener *self=owner; if (!self) return;
        dispatch_async(self->samples,^{
            if(gen!=self->generation)return;
            if(r) { self->transcript=r.bestTranscription.formattedString; self->partialTime=CACurrentMediaTime(); }
            if(r.isFinal || e) {
                NSString *phrase=r.isFinal ? self->transcript : nil; CFTimeInterval ended=self->lastVoice;
                self->generation++; self->request=nil; self->task=nil;
                if(phrase.length) [self runPhrase:phrase ended:ended];
                BOOL noSpeech=e && (e.code==1110 || e.code==203 || e.code==216 || e.code==301);
                if(e && !noSpeech)[self report:[NSString stringWithFormat:@"Speech engine: %@",e.localizedDescription]];
                NSInteger token=self->generation;
                dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(e && !noSpeech?2.0:0.01)*NSEC_PER_SEC),self->samples,^{if(self->generation==token)[self listen];});
            }
        });
    }];
}
- (void)captureOutput:(AVCaptureOutput *)out didOutputSampleBuffer:(CMSampleBufferRef)buffer fromConnection:(AVCaptureConnection *)connection {
    if (!request || ending) return;
    [request appendAudioSampleBuffer:buffer];
    CFTimeInterval now=CACurrentMediaTime();
    if (!receivedAudio) {receivedAudio=YES; [self report:[@"Listening on " stringByAppendingString:mic]];}
    CMBlockBufferRef block=CMSampleBufferGetDataBuffer(buffer);
    size_t length=0,total=0; char *bytes=NULL;
    if (block && CMBlockBufferGetDataPointer(block,0,&length,&total,&bytes)==kCMBlockBufferNoErr) {
        float energy=0; const int16_t *v=(const int16_t*)bytes; size_t n=length/2;
        for(size_t i=0;i<n;i+=4){float x=v[i]/32768.f;energy+=x*x;}
        if(n && energy*4/n>0.00006f) lastVoice=now;
    }
    if ((transcript.length && now-lastVoice>0.6 && now-partialTime>0.26) || now-began>53) {
        ending=YES; [request endAudio];
    }
}
- (void)startCapture {
    samples=dispatch_queue_create("audio.bitdepth.voice.samples",DISPATCH_QUEUE_SERIAL);
    actions=dispatch_queue_create("audio.bitdepth.voice.actions",DISPATCH_QUEUE_SERIAL);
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
        [self->capture addOutput:o]; [self listen]; [self->capture startRunning];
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
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    item=[NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength]; item.button.title=@"○ Voice";
    NSMenu *menu=[NSMenu new];statusItem=[menu addItemWithTitle:@"Starting" action:nil keyEquivalent:@""];
    lastAction=[menu addItemWithTitle:@"Ready for a command" action:nil keyEquivalent:@""];
    [menu addItem:[NSMenuItem separatorItem]];
    for(NSString *phrase in phrases())[menu addItemWithTitle:phrase action:nil keyEquivalent:@""];
    [menu addItemWithTitle:@"Quit Bitdepth Voice" action:@selector(terminate:) keyEquivalent:@"q"];item.menu=menu;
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
