#include "TurretActor.h"

DEFINE_LOG_CATEGORY(LogTurret); //@ variable LogTurret
static UE_DEFINE_GAMEPLAY_TAG(TAG_Turret_Fire, "Turret.Fire"); //@ variable TAG_Turret_Fire
struct FTurretColumn
{
    float FTurretStats::* Value; //@ field Value
};
DECLARE_STATS_GROUP(TEXT("Turret"), STATGROUP_Turret, STATCAT_Advanced); //@ variable STATGROUP_Turret
DECLARE_CYCLE_STAT(TEXT("Turret Aim"), STAT_TurretAim, STATGROUP_Turret); //@ variable STAT_TurretAim

IMPLEMENT_SIMPLE_AUTOMATION_TEST(FTurretAimTest, "Turret.Aim", EAutomationTestFlags::EngineFilter) //@ class FTurretAimTest
bool FTurretAimTest::RunTest(const FString& Parameters) //@ methodbody RunTest
{
    return true;
}

static TAutoConsoleVariable<int32> CVarTurretDebug( //@ variable CVarTurretDebug
    TEXT("turret.Debug"), 0, TEXT("Draw turret debug info"));

static FORCEINLINE float DegreesToTurn(float Degrees) //@ function DegreesToTurn
{
    return Degrees / 360.f;
}

ATurretActor::ATurretActor() //@ constructor ATurretActor
    : ShotsLeft(10) //! use ShotsLeft
{
    PrimaryActorTick.bCanEverTick = true;
}

void ATurretActor::BeginPlay() //@ methodbody BeginPlay
{
    Super::BeginPlay(); //! call BeginPlay
    DegreesToTurn(90.f); //! call DegreesToTurn
}

FVector ATurretActor::GetAimPoint() const //@ methodbody GetAimPoint
{
    return GetActorLocation(); //! call GetActorLocation
}

void ATurretActor::FireAt(AActor* Target, int32 Count) //@ methodbody FireAt
{
    if (GetShotsLeft() < Count) //! call GetShotsLeft
    {
        return;
    }
    OnFired.Broadcast(ShotsLeft); //! use OnFired
}
