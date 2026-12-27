#pragma once

#include "CoreMinimal.h"
#include "TurretActor.generated.h"

class UTurretMesh; //! forward UTurretMesh
struct FTurretStats; //! forward FTurretStats

DECLARE_LOG_CATEGORY_EXTERN(LogTurret, Log, All); //@ variable LogTurret
DECLARE_DYNAMIC_MULTICAST_DELEGATE_OneParam(FOnTurretFired, int32, ShotsLeft); //@ delegate FOnTurretFired

UENUM(BlueprintType)
enum class ETurretState : uint8 //@ enum ETurretState
{
    Idle UMETA(DisplayName = "Idle"), //@ enumerator Idle
    Firing, //@ enumerator Firing
};

USTRUCT(BlueprintType)
struct MYGAME_API FTurretStats //@ struct FTurretStats
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Turret")
    float FireRate = 2.5f; //@ field FireRate

    UPROPERTY()
    TArray<FName> SocketNames; //@ field SocketNames
};

UINTERFACE(MinimalAPI)
class UTargetable : public UInterface //@ class UTargetable
{
    GENERATED_BODY()
};

class MYGAME_API ITargetable //@ class ITargetable
{
    GENERATED_BODY()

public:
    virtual FVector GetAimPoint() const = 0; //@ method GetAimPoint
};

UCLASS(Blueprintable, meta = (DisplayName = "Turret (auto)"))
class MYGAME_API ATurretActor : public AActor, public ITargetable //@ class ATurretActor
{
    GENERATED_BODY()

public:
    ATurretActor(); //@ constructor ATurretActor

    virtual void BeginPlay() override; //@ method BeginPlay
    virtual FVector GetAimPoint() const override; //@ method GetAimPoint

    UFUNCTION(BlueprintCallable, Category = "Turret")
    void FireAt(AActor* Target, int32 Count = 1); //@ method FireAt

    UFUNCTION(BlueprintPure)
    FORCEINLINE int32 GetShotsLeft() const { return ShotsLeft; } //@ method GetShotsLeft

    UPROPERTY(BlueprintAssignable)
    FOnTurretFired OnFired; //@ field OnFired

protected:
    UPROPERTY(EditDefaultsOnly, meta = (ClampMin = "0"))
    int32 ShotsLeft = 10; //@ field ShotsLeft

    UPROPERTY(VisibleAnywhere)
    TObjectPtr<UTurretMesh> MeshComp; //@ field MeshComp

    UPROPERTY()
    class UTurretMesh* LegacyMesh; //@ field LegacyMesh

    TMap<FName, TArray<int32>> AmmoBySocket; //@ field AmmoBySocket
    FTimerHandle ReloadTimer; //@ field ReloadTimer
    uint8 bLocked : 1; //@ field bLocked
};

DECLARE_DELEGATE_RetVal_OneParam(bool, FCanFireTurret, const FTurretStats&); //@ delegate FCanFireTurret

class FTurretTicker //@ class FTurretTicker
#if WITH_EDITOR
    : public FTickableEditorObject
#else
    : public FTickableGameObject
#endif
{
public:
    void TickTurret(float Seconds); //@ method TickTurret
    float TurretSeconds; //@ field TurretSeconds
};
