#include <QGuiApplication>
#include <QWindow>
#include <QBackingStore>
#include <QPainter>
#include <QScreen>
#include <QTimer>
#include <QMouseEvent>
#include <QExposeEvent>
#include <QResizeEvent>
#include <QDateTime>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMap>
#include <QPointer>
#include <QDebug>
#include <QFile>
#include <QFileInfo>
#include <QCryptographicHash>
#include <sys/stat.h>
#include <unistd.h>
#include <csignal>
#include <LayerShellQt/Window>
#include <iostream>
#include <string>
#include <functional>
#include <algorithm>

static QString fileHash(QString path){
 QFile file(path);if(!file.open(QIODevice::ReadOnly))return {};
 QCryptographicHash hash(QCryptographicHash::Sha256);if(!hash.addData(&file))return {};
 return QString::fromLatin1(hash.result().toHex());
}
static bool enabled(const QString& base){
 QFileInfo dir(base);struct stat dm;if(!dir.isAbsolute()||dir.isSymLink()||!dir.isDir()||lstat(QFile::encodeName(base).constData(),&dm)||dm.st_uid!=geteuid()||(dm.st_mode&0077))return false;
 QString manifest=base+"/visual-enable.json";struct stat st;
 if(lstat(QFile::encodeName(manifest).constData(),&st)||!S_ISREG(st.st_mode)||st.st_uid!=geteuid()||(st.st_mode&0077)||st.st_nlink!=1||st.st_size>4096)return false;
 QFile f(manifest);if(!f.open(QIODevice::ReadOnly))return false;
 QJsonParseError err;auto d=QJsonDocument::fromJson(f.readAll(),&err);
 if(err.error!=QJsonParseError::NoError||!d.isObject())return false;
 auto o=d.object();if(o.size()!=5||!o["enabled"].toBool()||o["scope"]!="verified-actual-warning-visual-only")return false;
 return o["binary"].toString()==QCoreApplication::applicationFilePath()
   &&o["visual_sha256"].toString()==fileHash("/proc/self/exe")
   &&o["source_sha256"].toString()==fileHash(QString("/proc/%1/exe").arg(getppid()));
}
static const QMap<QString,QString> instructions={
 {"Tornado Warning","Take shelter now in a basement or interior room on the lowest floor, away from windows."},
 {"Extreme Wind Warning","Shelter now in a sturdy building, away from windows; follow official instructions."},
 {"Severe Thunderstorm Warning - Destructive","Move to an interior room on the lowest floor, away from windows."},
 {"Flash Flood Warning","Move to higher ground. Never enter floodwater."},
 {"Snow Squall Warning","Avoid travel. If driving, reduce speed and safely leave the roadway when possible."},
 {"Dust Storm Warning","Avoid driving in dust; if caught, pull off the road safely and follow official instructions."},
 {"Tsunami Warning","Move to high ground or inland; follow official evacuation orders."},
 {"Hurricane Warning","Follow official evacuation orders; otherwise shelter in a sturdy interior room away from windows."},
 {"Typhoon Warning","Follow official evacuation orders; otherwise shelter in a sturdy interior room away from windows."},
 {"Storm Surge Warning","Follow evacuation orders and move away from low-lying coastal areas."}
};
struct Alert{QString title,body; qint64 expiry;bool fixture;};
class Panel final:public QWindow{
 QBackingStore backing{this};Alert a;QRect dismiss;std::function<void()> closeAll;std::function<void()> exposed;bool reported=false;
public:
 Panel(QScreen* screen,const Alert& value,std::function<void()> close,std::function<void()> ready):a(value),closeAll(std::move(close)),exposed(std::move(ready)){
  setScreen(screen);setFlags(Qt::FramelessWindowHint|Qt::WindowDoesNotAcceptFocus);setTitle(a.title);
  auto* shell=LayerShellQt::Window::get(this);
  shell->setScreen(screen);shell->setWantsToBeOnActiveScreen(false);
  shell->setLayer(LayerShellQt::Window::LayerOverlay);
  shell->setAnchors(LayerShellQt::Window::AnchorNone);
  shell->setExclusiveZone(-1);shell->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityNone);
  shell->setActivateOnShow(false);shell->setCloseOnDismissed(true);shell->setScope("nws-alert-visual");
  auto updateSize=[this,screen,shell]{
   QSize target(std::min(780,screen->geometry().width()-48),std::min(330,screen->geometry().height()-48));
   target=target.expandedTo(QSize(240,180));setMinimumSize(target);setMaximumSize(target);resize(target);shell->setDesiredSize(target);
  };
  updateSize();QObject::connect(screen,&QScreen::geometryChanged,this,[updateSize](const QRect&){updateSize();});
 }
 void paint(){
  if(!isExposed())return;
  const QRect r(QPoint(0,0),size());backing.resize(size());backing.beginPaint(r);
  QPainter p(backing.paintDevice());p.setRenderHint(QPainter::Antialiasing);
  p.fillRect(r,QColor("#211214"));p.setPen(QPen(QColor("#ef8686"),3));p.drawRect(r.adjusted(2,2,-3,-3));
  int pad=28;int w=width()-2*pad;
  p.setPen(QColor("#ffb6b6"));p.setFont(QFont("Sans Serif",22,QFont::Bold));
  p.drawText(QRect(pad,18,w,75),Qt::AlignCenter|Qt::TextWordWrap,a.title);
  p.setPen(QColor("#e9d9db"));p.setFont(QFont("Sans Serif",13));
  auto expiry=QDateTime::fromMSecsSinceEpoch(a.expiry).toLocalTime();
  p.drawText(QRect(pad,94,w,35),Qt::AlignCenter,"Until: "+expiry.toString("yyyy-MM-dd h:mm AP"));
  p.setPen(Qt::white);p.setFont(QFont("Sans Serif",17));
  p.drawText(QRect(pad,137,w,height()-206),Qt::AlignCenter|Qt::TextWordWrap,a.body);
  dismiss=QRect(width()/2-100,height()-58,200,40);
  p.setBrush(QColor("#42282d"));p.setPen(QPen(QColor("#e7b5ba"),1));p.drawRoundedRect(dismiss,8,8);
  p.setPen(Qt::white);p.setFont(QFont("Sans Serif",12,QFont::Bold));p.drawText(dismiss,Qt::AlignCenter,"Dismiss");
  p.end();backing.endPaint();backing.flush(r);
  if(!reported){
   reported=true;
   // geometry report: screen name and logical panel dimensions; no private data.
   std::cout<<"visual_panel_exposed "<<screen()->name().toStdString()<<" "<<size().width()<<" "<<size().height()<<std::endl;exposed();
  }
 }
 void exposeEvent(QExposeEvent*)override{paint();}
 void resizeEvent(QResizeEvent*)override{paint();}
 void mousePressEvent(QMouseEvent* event)override{if(dismiss.contains(event->position().toPoint()))closeAll();}
};
int main(int argc,char** argv){
 std::signal(SIGPIPE,SIG_IGN);
 QGuiApplication app(argc,argv);
 app.setQuitOnLastWindowClosed(false);
 if(app.platformName()!="wayland"){qCritical()<<"Wayland layer shell required";return 78;}
 const auto args=app.arguments();Alert alert{};
 if(args.size()==2&&args[1]=="--silent-diagnostic"){
  alert={"SILENT VISUAL TEST - NO EMERGENCY","This is a visual-only test. No protective action is required.",QDateTime::currentMSecsSinceEpoch()+12000,true};
 }else if(args.size()==3&&args[1]=="--private-source"&&enabled(args[2])){
  std::string line;line.reserve(2048);char c;
  while(std::cin.get(c)&&c!='\n'){if(line.size()>=2048)return 78;line+=c;}
  QJsonParseError err;auto d=QJsonDocument::fromJson(QByteArray::fromStdString(line),&err);
  if(err.error!=QJsonParseError::NoError||!d.isObject())return 78;
  auto o=d.object();auto title=o["title"].toString(),body=o["instruction"].toString();
  auto checked=o["checked_ms"].toInteger(-1),expiry=o["expires_ms"].toInteger(-1),now=QDateTime::currentMSecsSinceEpoch();
  if(o.size()!=4||!instructions.contains(title)||instructions.value(title)!=body||checked<0||now<checked||now-checked>=60000||expiry<=now)return 78;
  alert={title,body,expiry,false};
 }else return 78;
 QMap<QScreen*,Panel*> panels;int exposed=0;bool ready=false;
 auto dismiss=[&]{app.quit();};
 auto report=[&]{if(++exposed>=panels.size()&&!ready){ready=true;std::cout<<"visual_windows_ready "<<exposed<<std::endl;}};
 auto add=[&](QScreen* screen){if(panels.contains(screen))return;auto* p=new Panel(screen,alert,dismiss,report);panels.insert(screen,p);p->show();};
 auto remove=[&](QScreen* screen){if(auto* p=panels.take(screen)){p->close();p->deleteLater();}};
 for(auto* screen:app.screens())add(screen);
 QObject::connect(&app,&QGuiApplication::screenAdded,&app,add);
 QObject::connect(&app,&QGuiApplication::screenRemoved,&app,remove);
 if(panels.isEmpty())return 3;
 QTimer timer;QObject::connect(&timer,&QTimer::timeout,&app,[&]{if(QDateTime::currentMSecsSinceEpoch()>=alert.expiry||(!alert.fixture&&!QFileInfo::exists(args[2]+"/visual-enable.json")))app.quit();});timer.start(250);
 int result=app.exec();
 for(auto* panel:panels){panel->close();delete panel;}
 return result;
}
